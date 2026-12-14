//! Existing repositories whose layout differs from the declared one.
//!
//! A declaration with `worktree`/`worktrees` wants a bare repository with the
//! checkouts next to it, while an older run (or the user) may have left a
//! regular clone whose working tree is the directory itself. Creating a
//! worktree for the branch that is already checked out there fails inside
//! libgit2, so the mismatch is detected first and the user decides what to do.

use std::fmt;
use std::fs;
use std::io::IsTerminal as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context as _, Result, anyhow, bail, ensure};
use git2::{Repository, RepositoryState, StatusOptions};

use super::config::{self, GitRepoConfig};
use crate::exec::Context;
use crate::ui::{self, emojis};

/// Holds the working files while the layout changes; a leftover one is never overwritten.
const STAGING: &str = ".over-reorganize";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Layout {
    Regular,
    BareWithWorktrees,
    Linked,
}

impl fmt::Display for Layout {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Regular => "a regular repository",
            Self::BareWithWorktrees => "a bare repository with worktrees",
            Self::Linked => "a linked worktree or submodule",
        })
    }
}

/// How an existing regular repository becomes a bare one with a worktree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Reorganization {
    /// Worktree name, which is also its directory under the repository.
    pub name: String,
    pub branch: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Reorganizable {
    Yes(Reorganization),
    No(String),
}

#[derive(Debug, Clone)]
pub(crate) struct Mismatch {
    pub target: PathBuf,
    pub found: Layout,
    pub declared: Layout,
    pub reorganization: Reorganizable,
    /// Why replacing the directory is refused, when it is.
    pub overwrite_blocked: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Choice {
    Reorganize,
    Skip,
    Overwrite,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Resolution {
    /// The target is ready for the normal clone and settings steps.
    Proceed,
    /// Leave the target as it is.
    Skip,
}

fn declared_layout(config: &GitRepoConfig) -> Layout {
    if config.worktree || config.worktrees.is_some() {
        Layout::BareWithWorktrees
    } else {
        Layout::Regular
    }
}

/// Compare an existing repository with its declaration; `None` when nothing is wrong.
pub(crate) fn inspect(
    ctx: &Context,
    target: &Path,
    config: &GitRepoConfig,
) -> Result<Option<Mismatch>> {
    // Symlinks and missing targets belong to the legacy migration and clone steps.
    if target.is_symlink() {
        return Ok(None);
    }
    let git = target.join(".git");
    let metadata = match fs::symlink_metadata(&git) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(error).with_context(|| format!("cannot inspect '{}'", git.display()));
        }
    };
    let found = if metadata.is_dir() {
        match Repository::open(target) {
            Ok(repo) if repo.is_bare() => Layout::BareWithWorktrees,
            Ok(_) => Layout::Regular,
            // A repository that cannot be opened is reported as broken elsewhere,
            // and must not be offered for deletion from here.
            Err(_) => return Ok(None),
        }
    } else {
        Layout::Linked
    };
    let declared = declared_layout(config);
    // A linked worktree already satisfies a declaration of a regular repository.
    if found == declared || (declared == Layout::Regular && found == Layout::Linked) {
        return Ok(None);
    }
    let reorganization = if declared == Layout::BareWithWorktrees && found == Layout::Regular {
        match plan_reorganization(target, config) {
            Ok(plan) => Reorganizable::Yes(plan),
            Err(reason) => Reorganizable::No(reason),
        }
    } else {
        Reorganizable::No(format!("{found} cannot be converted to {declared}"))
    };
    Ok(Some(Mismatch {
        target: target.to_path_buf(),
        found,
        declared,
        reorganization,
        overwrite_blocked: overwrite_blocked(ctx, target),
    }))
}

fn overwrite_blocked(ctx: &Context, target: &Path) -> Option<String> {
    let Ok(canonical) = target.canonicalize() else {
        return Some("its location cannot be resolved".into());
    };
    // Replacing a directory that holds the target root or the overlay source would delete them too.
    for (label, protected) in [
        ("the target root", &ctx.root),
        ("the overlay source repository", &ctx.repository.root),
    ] {
        if !protected.as_os_str().is_empty()
            && protected
                .canonicalize()
                .is_ok_and(|protected| protected.starts_with(&canonical))
        {
            return Some(format!("it contains {label}"));
        }
    }
    None
}

fn origin_head_branch(repo: &Repository) -> Option<String> {
    let reference = repo.find_reference("refs/remotes/origin/HEAD").ok()?;
    let target = reference.symbolic_target().ok()??;
    target
        .strip_prefix("refs/remotes/origin/")
        .map(str::to_owned)
}

/// Decide whether the regular repository can become the declared worktree as it is.
fn plan_reorganization(
    target: &Path,
    config: &GitRepoConfig,
) -> std::result::Result<Reorganization, String> {
    let git = target.join(".git");
    let repo = Repository::open(target).map_err(|error| format!("it cannot be opened: {error}"))?;
    if repo.state() != RepositoryState::Clean {
        return Err("a Git operation is in progress".into());
    }
    // Submodule links are relative to the working tree, so moving it one level down breaks them.
    if target.join(".gitmodules").exists() || git.join("modules").exists() {
        return Err("it has submodules, which depend on the current layout".into());
    }
    // An explicit work tree location would still point at the old directory.
    if git2::Config::open(&git.join("config"))
        .ok()
        .and_then(|local| local.get_string("core.worktree").ok())
        .is_some()
    {
        return Err("`core.worktree` is set".into());
    }
    let head = repo
        .head()
        .map_err(|_| "it has no commit on a branch yet".to_owned())?;
    if !head.is_branch() {
        return Err("HEAD is detached".into());
    }
    let branch = head
        .shorthand()
        .map_err(|_| "the checked out branch name is not valid UTF-8".to_owned())?
        .to_owned();
    let name = if config.worktree {
        let default = origin_head_branch(&repo).unwrap_or_else(|| branch.clone());
        if default != branch {
            return Err(format!(
                "branch '{branch}' is checked out but the default branch is '{default}'"
            ));
        }
        branch.clone()
    } else {
        config
            .worktrees
            .iter()
            .flatten()
            .filter(|(_, entry)| entry.branch == branch)
            .map(|(name, _)| name)
            .min()
            .cloned()
            .ok_or_else(|| {
                format!("branch '{branch}' is checked out but no declared worktree uses it")
            })?
    };
    config::validate_worktree_name(&name).map_err(|error| format!("{error:#}"))?;
    Ok(Reorganization { name, branch })
}

/// Whether the user can be asked: piped input and `--no-prompt` never authorize a change.
pub(crate) fn can_prompt(ctx: &Context) -> bool {
    terminal_available(ctx.no_prompt)
}

/// [`can_prompt`] for callers that have no [`Context`], only the `--no-prompt` choice.
pub(crate) fn terminal_available(no_prompt: bool) -> bool {
    !no_prompt && std::io::stdin().is_terminal() && std::io::stderr().is_terminal()
}

fn refusal(mismatch: &Mismatch) -> anyhow::Error {
    let advice = match &mismatch.reorganization {
        Reorganizable::Yes(_) => {
            "rerun in a terminal to reorganize, skip or replace it, or use --force to reorganize it"
                .to_owned()
        }
        Reorganizable::No(reason) => format!(
            "it cannot be reorganized ({reason}); move it aside, or rerun in a terminal to skip or replace it"
        ),
    };
    anyhow!(
        "'{}' is {} but the overlay declares {}: {advice}",
        mismatch.target.display(),
        mismatch.found,
        mismatch.declared,
    )
}

/// Resolve one mismatch. `ask` is only called when a person can answer.
pub(crate) fn resolve(
    ctx: &Context,
    mismatch: &Mismatch,
    interactive: bool,
    ask: &mut dyn FnMut(&Mismatch) -> Result<Choice>,
) -> Result<Resolution> {
    let choice = match &mismatch.reorganization {
        // `--force` covers the safe conversion only; it never replaces a repository.
        Reorganizable::Yes(_) if ctx.force => Choice::Reorganize,
        _ if interactive => ask(mismatch)?,
        _ => return Err(refusal(mismatch)),
    };
    match choice {
        Choice::Reorganize => {
            let Reorganizable::Yes(plan) = &mismatch.reorganization else {
                bail!("'{}' cannot be reorganized", mismatch.target.display());
            };
            reorganize(&mismatch.target, plan)?;
            Ok(Resolution::Proceed)
        }
        Choice::Overwrite => {
            if let Some(reason) = &mismatch.overwrite_blocked {
                bail!(
                    "refusing to replace '{}': {reason}",
                    mismatch.target.display()
                );
            }
            fs::remove_dir_all(&mismatch.target).with_context(|| {
                format!(
                    "could not remove '{}'; removal may be partial",
                    mismatch.target.display()
                )
            })?;
            Ok(Resolution::Proceed)
        }
        Choice::Skip => {
            ui::warn(format!(
                "{} skipped '{}': it is {} but the overlay declares {}",
                emojis::warning().for_stderr(),
                mismatch.target.display(),
                mismatch.found,
                mismatch.declared,
            ));
            Ok(Resolution::Skip)
        }
    }
}

/// What replacing the directory would lose, for the confirmation shown to the user.
fn overwrite_risks(target: &Path) -> Vec<String> {
    let mut risks = Vec::new();
    let dirty = |path: &Path| {
        // Ignored files are included because replacing the directory deletes them too.
        let mut options = StatusOptions::new();
        options
            .include_untracked(true)
            .recurse_untracked_dirs(true)
            .include_ignored(true)
            .recurse_ignored_dirs(true);
        Repository::open(path)
            .ok()
            .filter(|repo| !repo.is_bare())
            .and_then(|repo| {
                repo.statuses(Some(&mut options))
                    .ok()
                    .map(|s| !s.is_empty())
            })
            .unwrap_or(false)
    };
    let mut paths = vec![target.to_path_buf()];
    if let Ok(repo) = Repository::open(target)
        && repo.is_bare()
        && let Ok(names) = repo.worktrees()
    {
        paths.extend(
            names
                .iter()
                .flatten()
                .flatten()
                .map(|name| target.join(name)),
        );
    }
    if paths.iter().any(|path| dirty(path)) {
        risks.push("uncommitted, untracked and ignored files will be lost".to_owned());
    }
    risks.push(
        "local branches, stashes, history, hooks and configuration will be removed".to_owned(),
    );
    risks
}

/// Ask what to do with one mismatch, in a terminal.
pub(crate) fn prompt(mismatch: &Mismatch) -> Result<Choice> {
    let prompts = ui::prompt::Prompts::default();
    let mut select = prompts
        .select()
        .with_prompt(format!(
            "'{}' is {} but the overlay declares {}. What should happen?",
            mismatch.target.display(),
            mismatch.found,
            mismatch.declared,
        ))
        .inline();
    let mut default = 0;
    let mut items = Vec::new();
    match &mismatch.reorganization {
        Reorganizable::Yes(plan) => items.push((
            Choice::Reorganize,
            format!(
                "Reorganize: keep its files and move them to '{}/{}'",
                mismatch.target.display(),
                plan.name
            ),
        )),
        Reorganizable::No(reason) => {
            select = select.with_help(format!("It cannot be reorganized: {reason}"));
        }
    }
    // Skipping is the choice that cannot lose anything.
    default += items.len();
    items.push((Choice::Skip, "Skip: leave it as it is".to_owned()));
    if mismatch.overwrite_blocked.is_none() {
        items.push((
            Choice::Overwrite,
            "Overwrite: remove it and clone it again".to_owned(),
        ));
    }
    let choice = select
        .items(items)
        .default(default)
        .interact_opt()
        .context("layout selection interrupted")?
        .unwrap_or(Choice::Skip);
    if choice != Choice::Overwrite {
        return Ok(choice);
    }
    let confirmed = ui::prompt::Prompts::default()
        .confirm()
        .with_prompt(format!(
            "Permanently remove '{}'? {}",
            mismatch.target.display(),
            overwrite_risks(&mismatch.target).join("; ")
        ))
        .default(false)
        .interact()
        .context("overwrite confirmation failed")?;
    Ok(if confirmed {
        Choice::Overwrite
    } else {
        Choice::Skip
    })
}

/// Resolve every declared repository before any clone starts.
///
/// Prompts and file moves cannot share the concurrent clone tasks, so this runs first, one
/// repository at a time. It returns the repositories to continue with, plus one error for each
/// that cannot be resolved.
pub(crate) fn resolve_all(
    ctx: &Context,
    declared: Vec<(PathBuf, GitRepoConfig)>,
) -> (Vec<(PathBuf, GitRepoConfig)>, Vec<anyhow::Error>) {
    // A preview changes nothing, and the clone step ignores existing repositories in it.
    if ctx.dry_run {
        return (declared, Vec::new());
    }
    let interactive = can_prompt(ctx);
    let mut retained = Vec::new();
    let mut errors = Vec::new();
    for (target, config) in declared {
        let outcome = inspect(ctx, &target, &config).and_then(|mismatch| match mismatch {
            None => Ok(Resolution::Proceed),
            Some(mismatch) => resolve(ctx, &mismatch, interactive, &mut |mismatch| {
                prompt(mismatch)
            }),
        });
        match outcome {
            Ok(Resolution::Proceed) => retained.push((target, config)),
            Ok(Resolution::Skip) => {}
            Err(error) => errors.push(error),
        }
    }
    (retained, errors)
}

fn git_command(git_dir: &Path) -> Command {
    let mut command = Command::new("git");
    // Inherited repository variables would redirect the command to another repository.
    for name in [
        "GIT_DIR",
        "GIT_COMMON_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
        "GIT_PREFIX",
    ] {
        command.env_remove(name);
    }
    command.arg("--git-dir").arg(git_dir);
    #[cfg(all(test, unix))]
    {
        // Unit tests must not depend on a developer's global Git configuration.
        command
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1");
    }
    command
}

fn set_bare(git: &Path, bare: bool) -> Result<()> {
    crate::document_edit::git::write(
        &git.join("config"),
        std::collections::BTreeMap::from([(
            "core.bare".to_owned(),
            Some(if bare { "true" } else { "false" }.into()),
        )]),
    )
}

/// One reversible change, recorded so that a failure restores the previous layout.
enum Step {
    Staging(PathBuf),
    Moved { from: PathBuf, to: PathBuf },
    Bare(PathBuf),
    Worktree { admin: PathBuf, dir: PathBuf },
}

#[derive(Default)]
struct Journal(Vec<Step>);

impl Journal {
    fn rename(&mut self, from: PathBuf, to: PathBuf) -> Result<()> {
        fs::rename(&from, &to).with_context(|| {
            format!("could not move '{}' to '{}'", from.display(), to.display())
        })?;
        self.0.push(Step::Moved { from, to });
        Ok(())
    }

    /// Undo in reverse order, continuing past failures so as much as possible is restored.
    fn undo(self) -> Vec<String> {
        let mut failures = Vec::new();
        for step in self.0.into_iter().rev() {
            let result: Result<()> = match step {
                Step::Moved { from, to } => fs::rename(&to, &from).map_err(Into::into),
                Step::Bare(git) => set_bare(&git, false),
                Step::Worktree { admin, dir } => fs::remove_dir_all(&admin)
                    .and_then(|()| fs::remove_file(dir.join(".git")))
                    .and_then(|()| fs::remove_dir(&dir))
                    .map_err(Into::into),
                Step::Staging(path) => fs::remove_dir(&path).map_err(Into::into),
            };
            if let Err(error) = result {
                failures.push(format!("{error:#}"));
            }
        }
        failures
    }
}

/// Turn a regular repository into a bare one holding its current checkout as a worktree.
///
/// The working files, including untracked and ignored ones, and the staged changes are kept.
/// Any failure restores the previous layout.
pub(crate) fn reorganize(target: &Path, plan: &Reorganization) -> Result<()> {
    let mut journal = Journal::default();
    match perform(target, plan, &mut journal) {
        Ok(()) => Ok(()),
        Err(error) => {
            let failures = journal.undo();
            if failures.is_empty() {
                Err(error.context(format!(
                    "could not reorganize '{}'; its previous layout was restored",
                    target.display()
                )))
            } else {
                Err(error.context(format!(
                    "could not reorganize '{}', and restoring it failed ({}); \
                     its files may be in '{}'",
                    target.display(),
                    failures.join("; "),
                    target.join(STAGING).display()
                )))
            }
        }
    }
}

fn perform(target: &Path, plan: &Reorganization, journal: &mut Journal) -> Result<()> {
    let git = target.join(".git");
    let staging = target.join(STAGING);
    // A leftover directory may hold someone's files, so never reuse it.
    fs::create_dir(&staging)
        .with_context(|| format!("could not create '{}'", staging.display()))?;
    journal.0.push(Step::Staging(staging.clone()));

    let entries = fs::read_dir(target)?
        .map(|entry| entry.map(|entry| (entry.file_name(), entry.path())))
        .collect::<std::io::Result<Vec<_>>>()?;
    let moved: Vec<_> = entries
        .into_iter()
        .filter(|(name, _)| name != ".git" && name != STAGING)
        .collect();
    for (name, path) in &moved {
        journal.rename(path.clone(), staging.join(name))?;
    }

    set_bare(&git, true)?;
    journal.0.push(Step::Bare(git.clone()));

    let worktree = target.join(&plan.name);
    let output = git_command(&git)
        .args(["worktree", "add", "--no-checkout"])
        .arg(&worktree)
        .arg(&plan.branch)
        .output()
        .context("could not execute Git")?;
    ensure!(
        output.status.success(),
        "Git could not add the worktree: {}",
        String::from_utf8_lossy(&output.stderr).trim()
    );
    let link =
        fs::read_to_string(worktree.join(".git")).context("the new worktree has no `.git` file")?;
    let admin = link
        .trim()
        .strip_prefix("gitdir:")
        .map(|path| PathBuf::from(path.trim()))
        .context("the new worktree's `.git` file does not name its administrative directory")?;
    journal.0.push(Step::Worktree {
        admin: admin.clone(),
        dir: worktree.clone(),
    });

    // The index belongs to the worktree now; keeping it preserves staged changes and file timestamps.
    let index = git.join("index");
    if index.exists() {
        journal.rename(index, admin.join("index"))?;
    }
    for (name, _) in &moved {
        journal.rename(staging.join(name), worktree.join(name))?;
    }
    fs::remove_dir(&staging)
        .with_context(|| format!("could not remove '{}'", staging.display()))?;
    // The directory is gone, so the journal must not try to remove it again.
    journal
        .0
        .retain(|step| !matches!(step, Step::Staging(path) if path == &staging));
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use assert_fs::TempDir;
    use assert_fs::prelude::*;
    use git2::Signature;

    use super::*;
    use crate::actions::git::config::WorktreeEntry;

    /// A source repository with one commit on `main`.
    fn source(dir: &Path) -> Repository {
        let repo = Repository::init(dir).unwrap();
        fs::write(dir.join("tracked.txt"), "tracked\n").unwrap();
        let mut index = repo.index().unwrap();
        index.add_path(Path::new("tracked.txt")).unwrap();
        index.write().unwrap();
        let tree = repo.find_tree(index.write_tree().unwrap()).unwrap();
        let signature = Signature::now("Test", "test@example.com").unwrap();
        repo.commit(
            Some("refs/heads/main"),
            &signature,
            &signature,
            "initial",
            &tree,
            &[],
        )
        .unwrap();
        repo.set_head("refs/heads/main").unwrap();
        drop(tree);
        repo
    }

    fn config(
        url: &str,
        worktree: bool,
        worktrees: Option<HashMap<String, WorktreeEntry>>,
    ) -> GitRepoConfig {
        GitRepoConfig {
            url: url.to_owned(),
            branch: None,
            tag: None,
            rev: None,
            recurse_submodules: false,
            worktree,
            per_worktree_config: false,
            worktrees,
            remotes: None,
            config: None,
            worktree_config: None,
        }
    }

    fn regular_clone(temp: &TempDir) -> (PathBuf, GitRepoConfig) {
        let origin = temp.child("origin");
        origin.create_dir_all().unwrap();
        source(origin.path());
        let target = temp.child("clone");
        Repository::clone(origin.path().to_str().unwrap(), target.path()).unwrap();
        (
            target.path().to_path_buf(),
            config(origin.path().to_str().unwrap(), true, None),
        )
    }

    fn context(force: bool) -> std::sync::Arc<Context> {
        Context::builder().no_prompt(true).force(force).build()
    }

    #[test]
    fn a_regular_clone_is_a_mismatch_when_a_worktree_layout_is_declared() {
        let temp = TempDir::new().unwrap();
        let (target, config) = regular_clone(&temp);
        let mismatch = inspect(&context(false), &target, &config).unwrap().unwrap();
        assert_eq!(mismatch.found, Layout::Regular);
        assert_eq!(mismatch.declared, Layout::BareWithWorktrees);
        assert_eq!(
            mismatch.reorganization,
            Reorganizable::Yes(Reorganization {
                name: "main".into(),
                branch: "main".into()
            })
        );
    }

    #[test]
    fn a_regular_clone_matches_a_regular_declaration() {
        let temp = TempDir::new().unwrap();
        let (target, mut config) = regular_clone(&temp);
        config.worktree = false;
        assert!(
            inspect(&context(false), &target, &config)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn a_missing_target_is_not_a_mismatch() {
        let temp = TempDir::new().unwrap();
        let config = config("unused", true, None);
        assert!(
            inspect(&context(false), &temp.path().join("absent"), &config)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn a_bare_repository_is_a_mismatch_when_a_regular_one_is_declared() {
        let temp = TempDir::new().unwrap();
        let target = temp.child("bare");
        target.create_dir_all().unwrap();
        Repository::init_bare(target.path().join(".git")).unwrap();
        let config = config("unused", false, None);
        let mismatch = inspect(&context(false), target.path(), &config)
            .unwrap()
            .unwrap();
        assert_eq!(mismatch.found, Layout::BareWithWorktrees);
        assert!(matches!(mismatch.reorganization, Reorganizable::No(_)));
    }

    #[test]
    fn reorganizing_keeps_untracked_files_staged_changes_and_the_branch() {
        let temp = TempDir::new().unwrap();
        let (target, config) = regular_clone(&temp);
        fs::write(target.join("untracked.txt"), "mine\n").unwrap();
        fs::write(target.join("tracked.txt"), "changed\n").unwrap();
        let repo = Repository::open(&target).unwrap();
        let mut index = repo.index().unwrap();
        index.add_path(Path::new("tracked.txt")).unwrap();
        index.write().unwrap();
        drop(index);
        drop(repo);

        let mismatch = inspect(&context(false), &target, &config).unwrap().unwrap();
        let Reorganizable::Yes(plan) = mismatch.reorganization else {
            panic!("expected a reorganizable repository");
        };
        reorganize(&target, &plan).unwrap();

        assert_eq!(
            fs::read_to_string(target.join("main/untracked.txt")).unwrap(),
            "mine\n"
        );
        assert_eq!(
            fs::read_to_string(target.join("main/tracked.txt")).unwrap(),
            "changed\n"
        );
        assert!(!target.join("tracked.txt").exists());
        assert!(!target.join(STAGING).exists());
        let bare = Repository::open(&target).unwrap();
        assert!(bare.is_bare());
        let worktree = Repository::open(target.join("main")).unwrap();
        assert_eq!(worktree.head().unwrap().shorthand().unwrap(), "main");
        let staged = worktree
            .statuses(None)
            .unwrap()
            .iter()
            .any(|entry| entry.status().contains(git2::Status::INDEX_MODIFIED));
        assert!(staged, "the staged change must survive");
        // The result is what the clone step expects, so it does not fail again.
        assert!(
            inspect(&context(false), &target, &config)
                .unwrap()
                .is_none()
        );
        assert_eq!(
            super::super::worktree_presence(&bare, "main", &target.join("main")).unwrap(),
            super::super::WorktreePresence::Valid
        );
    }

    #[test]
    fn a_leftover_staging_directory_stops_the_reorganization_and_changes_nothing() {
        let temp = TempDir::new().unwrap();
        let (target, config) = regular_clone(&temp);
        fs::create_dir(target.join(STAGING)).unwrap();
        let mismatch = inspect(&context(false), &target, &config).unwrap().unwrap();
        let Reorganizable::Yes(plan) = mismatch.reorganization else {
            panic!("expected a reorganizable repository");
        };
        assert!(reorganize(&target, &plan).is_err());
        assert!(target.join("tracked.txt").exists());
        assert!(!Repository::open(&target).unwrap().is_bare());
    }

    #[test]
    fn a_failed_reorganization_restores_the_previous_layout() {
        let temp = TempDir::new().unwrap();
        let (target, _) = regular_clone(&temp);
        fs::write(target.join("untracked.txt"), "mine\n").unwrap();
        // An unknown branch makes Git refuse the worktree after the files were already moved.
        let plan = Reorganization {
            name: "main".into(),
            branch: "does-not-exist".into(),
        };
        let error = reorganize(&target, &plan).unwrap_err();
        assert!(
            format!("{error:#}").contains("previous layout was restored"),
            "{error:#}"
        );
        assert!(target.join("tracked.txt").exists());
        assert!(target.join("untracked.txt").exists());
        assert!(!target.join(STAGING).exists());
        assert!(!target.join("main").exists());
        assert!(!Repository::open(&target).unwrap().is_bare());
    }

    #[test]
    fn a_checked_out_branch_other_than_the_declared_one_is_not_reorganizable() {
        let temp = TempDir::new().unwrap();
        let (target, _) = regular_clone(&temp);
        let repo = Repository::open(&target).unwrap();
        let commit = repo.head().unwrap().peel_to_commit().unwrap();
        repo.branch("feature", &commit, false).unwrap();
        repo.set_head("refs/heads/feature").unwrap();
        let named = config(
            "unused",
            false,
            Some(HashMap::from([(
                "main".to_owned(),
                WorktreeEntry {
                    branch: "main".into(),
                    config: None,
                },
            )])),
        );
        let mismatch = inspect(&context(false), &target, &named).unwrap().unwrap();
        let Reorganizable::No(reason) = mismatch.reorganization else {
            panic!("a branch no declared worktree uses must not be reorganized");
        };
        assert!(reason.contains("feature"), "{reason}");
    }

    #[test]
    fn a_detached_head_is_not_reorganizable() {
        let temp = TempDir::new().unwrap();
        let (target, config) = regular_clone(&temp);
        let repo = Repository::open(&target).unwrap();
        let id = repo.head().unwrap().peel_to_commit().unwrap().id();
        repo.set_head_detached(id).unwrap();
        let mismatch = inspect(&context(false), &target, &config).unwrap().unwrap();
        assert!(
            matches!(mismatch.reorganization, Reorganizable::No(reason) if reason.contains("detached"))
        );
    }

    #[test]
    fn without_a_terminal_a_mismatch_fails_with_advice_and_changes_nothing() {
        let temp = TempDir::new().unwrap();
        let (target, config) = regular_clone(&temp);
        let ctx = context(false);
        let mismatch = inspect(&ctx, &target, &config).unwrap().unwrap();
        let error =
            resolve(&ctx, &mismatch, false, &mut |_| panic!("must not prompt")).unwrap_err();
        let message = error.to_string();
        assert!(message.contains("a regular repository"), "{message}");
        assert!(message.contains("--force"), "{message}");
        assert!(target.join("tracked.txt").exists());
    }

    #[test]
    fn force_reorganizes_without_asking() {
        let temp = TempDir::new().unwrap();
        let (target, config) = regular_clone(&temp);
        let ctx = context(true);
        let mismatch = inspect(&ctx, &target, &config).unwrap().unwrap();
        let resolution =
            resolve(&ctx, &mismatch, false, &mut |_| panic!("must not prompt")).unwrap();
        assert_eq!(resolution, Resolution::Proceed);
        assert!(target.join("main/tracked.txt").exists());
    }

    #[test]
    fn force_never_replaces_a_repository_that_cannot_be_reorganized() {
        let temp = TempDir::new().unwrap();
        let (target, config) = regular_clone(&temp);
        let repo = Repository::open(&target).unwrap();
        let id = repo.head().unwrap().peel_to_commit().unwrap().id();
        repo.set_head_detached(id).unwrap();
        let ctx = context(true);
        let mismatch = inspect(&ctx, &target, &config).unwrap().unwrap();
        assert!(resolve(&ctx, &mismatch, false, &mut |_| panic!("must not prompt")).is_err());
        assert!(target.join("tracked.txt").exists());
    }

    #[test]
    fn skipping_leaves_the_repository_untouched_and_succeeds() {
        let temp = TempDir::new().unwrap();
        let (target, config) = regular_clone(&temp);
        let ctx = context(false);
        let mismatch = inspect(&ctx, &target, &config).unwrap().unwrap();
        let resolution = resolve(&ctx, &mismatch, true, &mut |_| Ok(Choice::Skip)).unwrap();
        assert_eq!(resolution, Resolution::Skip);
        assert!(target.join("tracked.txt").exists());
        assert!(!Repository::open(&target).unwrap().is_bare());
    }

    #[test]
    fn overwriting_removes_the_directory_so_it_can_be_cloned_again() {
        let temp = TempDir::new().unwrap();
        let (target, config) = regular_clone(&temp);
        let ctx = context(false);
        let mismatch = inspect(&ctx, &target, &config).unwrap().unwrap();
        let resolution = resolve(&ctx, &mismatch, true, &mut |_| Ok(Choice::Overwrite)).unwrap();
        assert_eq!(resolution, Resolution::Proceed);
        assert!(!target.exists());
    }

    #[test]
    fn a_directory_holding_the_target_root_cannot_be_replaced() {
        let temp = TempDir::new().unwrap();
        let (target, config) = regular_clone(&temp);
        let ctx = Context::builder()
            .no_prompt(true)
            .root(temp.path().to_path_buf())
            .build();
        let mismatch = inspect(&ctx, &target, &config).unwrap().unwrap();
        // The root is the parent here, so only a directory that contains it is blocked.
        assert!(mismatch.overwrite_blocked.is_none());
        let inside = Context::builder()
            .no_prompt(true)
            .root(target.join("deeper"))
            .build();
        fs::create_dir(target.join("deeper")).unwrap();
        let mismatch = inspect(&inside, &target, &config).unwrap().unwrap();
        assert!(mismatch.overwrite_blocked.is_some());
        assert!(resolve(&inside, &mismatch, true, &mut |_| Ok(Choice::Overwrite)).is_err());
        assert!(target.join("tracked.txt").exists());
    }

    #[test]
    fn resolving_all_drops_skipped_repositories_and_collects_the_failures() {
        let temp = TempDir::new().unwrap();
        let (target, config) = regular_clone(&temp);
        let (retained, errors) = resolve_all(&context(false), vec![(target, config)]);
        // Without a terminal the mismatch is an error, and the repository is not cloned over.
        assert!(retained.is_empty());
        assert_eq!(errors.len(), 1);
    }
}
