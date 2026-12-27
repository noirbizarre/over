//! The source repository as one overlay sees it: the repository, and the branch the overlay
//! tracks in it.
//!
//! Branches are ordinary Git branches. Only the choice of which one an overlay follows is
//! Over's, and it lives in the local state file, so it never travels between machines.

use std::ops::Deref;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result};
use git2::{Commit, ErrorCode, Repository};

use super::state;

/// Records which branch `host/<hostname>` collects commits for. Without it, checking out
/// another branch with Git would silently hand that branch the pending commits.
const HOST_OWNER: &str = "refs/over/host-owner";

pub(crate) struct Source {
    repo: Repository,
    tracked: Option<String>,
    /// Set when `tracked` comes from `branch`: the directory it must hold.
    configured: Option<PathBuf>,
}

impl Deref for Source {
    type Target = Repository;

    fn deref(&self) -> &Repository {
        &self.repo
    }
}

/// The local branch `reference` names, if it is a local branch reference.
fn branch_name(reference: &str) -> Option<&str> {
    reference.strip_prefix("refs/heads/")
}

fn symbolic_branch(repo: &Repository, name: &str) -> Result<Option<String>> {
    match repo.find_reference(name) {
        Ok(reference) => Ok(reference
            .symbolic_target()
            .ok()
            .flatten()
            .and_then(branch_name)
            .map(str::to_owned)),
        Err(error) if error.code() == ErrorCode::NotFound => Ok(None),
        Err(error) => Err(error).with_context(|| format!("failed to read '{name}'")),
    }
}

/// The branch checked out in this worktree; `None` when `HEAD` is detached.
pub(crate) fn checked_out(repo: &Repository) -> Result<Option<String>> {
    symbolic_branch(repo, "HEAD")
}

/// The branch an overlay without a choice or a `branch` follows: the remote's default branch when it has a
/// local counterpart, the checked-out branch otherwise.
pub(crate) fn automatic_branch(repo: &Repository) -> Result<Option<String>> {
    if let Ok(reference) = repo.find_reference("refs/remotes/origin/HEAD")
        && let Ok(Some(target)) = reference.symbolic_target()
        && let Some(name) = target.strip_prefix("refs/remotes/origin/")
        && repo.find_branch(name, git2::BranchType::Local).is_ok()
    {
        return Ok(Some(name.to_owned()));
    }
    // A host branch checked out by hand is not a branch to track.
    Ok(checked_out(repo)?.filter(|name| !is_host_branch(name)))
}

/// Whether `name` is one of the branches `over commit` records on.
pub(crate) fn is_host_branch(name: &str) -> bool {
    name.starts_with("host/")
}

/// The branch chosen for the overlay holding `managed`, by `over switch`.
fn chosen(repo: &Repository, managed: &Path) -> Result<Option<String>> {
    let Some(workdir) = repo.workdir() else {
        return Ok(None);
    };
    let file = state::state_file()?;
    let recorded = crate::memo::cached("checkout-state", file.path(), || file.inspect_blocking())?;
    if recorded.branches.is_empty() {
        return Ok(None);
    }
    let workdir = crate::overlays::mapping::physical(workdir)?;
    let mut found: Option<&state::BranchSelection> = None;
    for selection in &recorded.branches {
        // The longest directory wins, so a nested overlay's own choice beats its parent's.
        if managed.starts_with(&selection.path)
            && crate::overlays::mapping::physical(&selection.repository)? == workdir
            && found.is_none_or(|best| selection.path.starts_with(&best.path))
        {
            found = Some(selection);
        }
    }
    Ok(found.map(|selection| selection.branch.clone()))
}

impl Source {
    /// `repo` as seen by the overlay whose files are at `managed`, configured with
    /// `default_branch`.
    pub(crate) fn new(
        repo: Repository,
        managed: &Path,
        default_branch: Option<&str>,
    ) -> Result<Self> {
        let mut configured = None;
        let tracked = match (chosen(&repo, managed)?, default_branch) {
            (Some(branch), _) => Some(branch),
            (None, Some(branch)) => {
                configured = Some(managed.to_path_buf());
                Some(branch.to_owned())
            }
            (None, None) => automatic_branch(&repo)?,
        };
        Ok(Self {
            repo,
            tracked,
            configured,
        })
    }

    /// `repo` following `tracked`, for a caller that already resolved the branch.
    pub(crate) fn tracking(repo: Repository, tracked: Option<String>) -> Self {
        Self {
            repo,
            tracked,
            configured: None,
        }
    }

    /// The tracked branch; `None` only when nothing names one (detached `HEAD`).
    pub(crate) fn tracked(&self) -> Option<&str> {
        self.tracked.as_deref()
    }

    /// Whether the tracked branch is the one checked out here, so that the source files
    /// and index belong to it.
    pub(crate) fn follows_head(&self) -> bool {
        match &self.tracked {
            None => true,
            Some(branch) => checked_out(&self.repo)
                .ok()
                .flatten()
                .is_some_and(|head| &head == branch),
        }
    }

    /// The tip of the tracked branch, without the commits waiting on the host branch.
    pub(crate) fn upstream(&self) -> Result<Commit<'_>> {
        let Some(branch) = self.tracked.as_deref().filter(|_| !self.follows_head()) else {
            return self
                .repo
                .head()
                .context("source repository has no HEAD yet (no commits)")?
                .peel_to_commit()
                .map_err(Into::into);
        };
        let commit = self
            .repo
            .find_reference(&format!("refs/heads/{branch}"))
            .with_context(|| {
                let remedy = match self.configured {
                    Some(_) => format!(
                        "create it with `git branch {branch} origin/{branch}`, or change `branch`"
                    ),
                    None => "choose another with `over switch`".to_owned(),
                };
                format!(
                    "tracked branch '{branch}' does not exist in the source repository; {remedy}"
                )
            })?
            .peel_to_commit()?;
        // Nobody asked to switch: synchronizing against a branch without the overlay
        // would remove every file of its checkout.
        if let Some(managed) = &self.configured
            && !managed.as_os_str().is_empty()
        {
            anyhow::ensure!(
                commit
                    .tree()?
                    .get_path(managed)
                    .is_ok_and(|entry| entry.kind() == Some(git2::ObjectType::Tree)),
                "`branch` '{branch}' has no directory '{}'; change the setting or add the directory to the branch",
                managed.display()
            );
        }
        Ok(commit)
    }

    /// Encryption rules can be read from the checked-out files, so a tracked branch whose
    /// rules differ could leave a protected file unencrypted.
    pub(crate) fn ensure_same_encryption_rules(&self, tree: &git2::Tree<'_>) -> Result<()> {
        let head = self.repo.head()?.peel_to_tree()?;
        if head.id() == tree.id()
            || (head.get_name(".over").is_none() && tree.get_name(".over").is_none())
        {
            return Ok(());
        }
        anyhow::ensure!(
            encryption_rules(&head)? == encryption_rules(tree)?,
            "its encryption rules differ from those of the checked-out branch"
        );
        Ok(())
    }

    /// Refuse to write checkout content into the object database when the tracked branch
    /// protects files differently: the rules in force are the checked-out ones, so a file
    /// only the tracked branch protects would be recorded as plaintext.
    pub(crate) fn ensure_safe_to_record(&self) -> Result<()> {
        if self.follows_head() {
            return Ok(());
        }
        self.ensure_same_encryption_rules(&self.upstream()?.tree()?)
            .with_context(|| {
                format!(
                    "cannot record changes for branch '{}'; check it out in the source repository first",
                    self.tracked().unwrap_or("HEAD")
                )
            })
    }

    /// Fix the owner of `host/<hostname>` while it holds commits, before anything can make
    /// another branch look like the one they were made for.
    pub(crate) fn record_host_owner_if_pending(&self) -> Result<()> {
        if self.pending_host_owner()?.is_some() {
            self.record_host_owner()?;
        }
        Ok(())
    }

    /// The branch `host/<hostname>` still has commits for, if it has any.
    pub(crate) fn pending_host_owner(&self) -> Result<Option<String>> {
        let Some(owner) = symbolic_branch(&self.repo, HOST_OWNER)?.or(checked_out(&self.repo)?)
        else {
            return Ok(None);
        };
        let primary = super::host::primary_reference();
        let Ok(host) = self.repo.refname_to_id(&primary) else {
            return Ok(None);
        };
        let Ok(tip) = self.repo.refname_to_id(&format!("refs/heads/{owner}")) else {
            return Ok(Some(owner));
        };
        let integrated = host == tip || self.repo.graph_descendant_of(tip, host)?;
        Ok((!integrated).then_some(owner))
    }

    /// What distinguishes this branch's host branch and staging from the unsuffixed ones;
    /// `None` for the branch that owns `host/<hostname>`.
    pub(crate) fn suffix(&self) -> Option<&str> {
        let tracked = self.tracked.as_deref()?;
        let owner = symbolic_branch(&self.repo, HOST_OWNER)
            .ok()
            .flatten()
            .or_else(|| checked_out(&self.repo).ok().flatten());
        (owner.as_deref() != Some(tracked)).then_some(tracked)
    }

    /// Identifies what is committed and staged together: a repository and a branch.
    pub(crate) fn key(&self) -> PathBuf {
        match self.suffix() {
            None => self.repo.path().to_path_buf(),
            Some(branch) => self.private_directory(branch),
        }
    }

    pub(crate) fn private_directory(&self, branch: &str) -> PathBuf {
        // One directory level per branch: `a` and `a/b` must not nest.
        self.repo
            .path()
            .join("over")
            .join("on")
            .join(branch.replace('%', "%25").replace('/', "%2F"))
    }

    /// Remember which branch `host/<hostname>` belongs to, once.
    pub(crate) fn record_host_owner(&self) -> Result<()> {
        if symbolic_branch(&self.repo, HOST_OWNER)?.is_some() {
            return Ok(());
        }
        let Some(branch) = checked_out(&self.repo)? else {
            return Ok(());
        };
        self.repo.reference_symbolic(
            HOST_OWNER,
            &format!("refs/heads/{branch}"),
            true,
            "over: owner of the host branch",
        )?;
        Ok(())
    }
}

/// The Git attributes and crypt metadata of `tree`, which together decide what is encrypted.
fn encryption_rules(tree: &git2::Tree<'_>) -> Result<Vec<(String, git2::Oid)>> {
    let mut rules = Vec::new();
    tree.walk(git2::TreeWalkMode::PreOrder, |directory, entry| {
        if entry.kind() == Some(git2::ObjectType::Blob)
            && let Ok(name) = entry.name()
            && (name == ".gitattributes" || directory.starts_with(".over/"))
        {
            rules.push((format!("{directory}{name}"), entry.id()));
        }
        git2::TreeWalkResult::Ok
    })?;
    Ok(rules)
}
