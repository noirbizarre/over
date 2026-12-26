//! The local branch `over commit` records virtual checkout changes on.
//!
//! `host/<hostname>` is never checked out. It starts at the source repository's `HEAD`,
//! collects this machine's checkout commits, and `over sync` brings them into `HEAD` with
//! a fast-forward, rebasing the branch first when `HEAD` has moved. Only that step touches
//! the source files, so committing from a checkout never edits them.

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{Context as _, Result, bail, ensure};
use git2::{Commit, ErrorCode, Index, IndexEntry, Oid, Repository};

/// Full name of this machine's host branch.
pub(crate) fn reference() -> String {
    let name: String = gethostname::gethostname()
        .to_string_lossy()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    let name = if name.is_empty() {
        "local"
    } else {
        name.as_str()
    };
    format!("refs/heads/host/{name}")
}

/// Short name, as Git shows it.
pub(crate) fn branch() -> String {
    reference().trim_start_matches("refs/heads/").to_owned()
}

fn copy(entry: &IndexEntry) -> IndexEntry {
    IndexEntry {
        ctime: entry.ctime,
        mtime: entry.mtime,
        dev: entry.dev,
        ino: entry.ino,
        mode: entry.mode,
        uid: entry.uid,
        gid: entry.gid,
        file_size: entry.file_size,
        id: entry.id,
        flags: entry.flags,
        flags_extended: entry.flags_extended,
        path: entry.path.clone(),
    }
}

fn lookup(repo: &Repository) -> Result<Option<Oid>> {
    match repo.refname_to_id(&reference()) {
        Ok(oid) => Ok(Some(oid)),
        Err(error) if error.code() == ErrorCode::NotFound => Ok(None),
        Err(error) => Err(error).context("failed to read the host branch"),
    }
}

/// The commit virtual checkouts are materialized from and committed on top of: the host
/// branch while it holds commits `HEAD` does not have, `HEAD` otherwise.
pub(crate) fn tip(repo: &Repository) -> Result<Commit<'_>> {
    let head = repo
        .head()
        .context("source repository has no HEAD yet (no commits)")?
        .peel_to_commit()?;
    let Some(host) = lookup(repo)? else {
        return Ok(head);
    };
    if host == head.id() || repo.graph_descendant_of(head.id(), host)? {
        return Ok(head);
    }
    Ok(repo.find_commit(host)?)
}

/// Refuse to commit while the host branch is checked out: moving it would leave that
/// worktree's files behind.
pub(crate) fn ensure_not_checked_out(repo: &Repository) -> Result<()> {
    let head = repo.find_reference("HEAD")?;
    ensure!(
        head.symbolic_target().ok().flatten() != Some(reference().as_str()),
        "the source repository has '{}' checked out; switch to another branch first",
        branch()
    );
    Ok(())
}

/// Where the host branch stands relative to `HEAD`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Position {
    /// Nothing on the host branch that `HEAD` lacks.
    Integrated,
    /// Host commits that `HEAD` can fast-forward to.
    Ahead(usize),
    /// Both have commits of their own.
    Diverged,
}

pub(crate) fn position(repo: &Repository) -> Result<Position> {
    let tip = tip(repo)?.id();
    let head = repo.head()?.peel_to_commit()?.id();
    if tip == head {
        return Ok(Position::Integrated);
    }
    let (ahead, behind) = repo.graph_ahead_behind(tip, head)?;
    Ok(if behind == 0 {
        Position::Ahead(ahead)
    } else {
        Position::Diverged
    })
}

/// Replay the host commits on top of `HEAD`, in memory. A conflict leaves the branch as it
/// was and names the files.
pub(crate) fn rebase(repo: &Repository) -> Result<()> {
    if position(repo)? != Position::Diverged {
        return Ok(());
    }
    let old = tip(repo)?.id();
    let mut onto = repo.head()?.peel_to_commit()?;
    let mut walk = repo.revwalk()?;
    walk.push(old)?;
    walk.hide(onto.id())?;
    walk.set_sorting(git2::Sort::TOPOLOGICAL | git2::Sort::REVERSE)?;
    for oid in walk {
        let commit = repo.find_commit(oid?)?;
        ensure!(
            commit.parent_count() == 1,
            "'{}' contains a merge commit; rebase it onto HEAD with Git, then rerun over sync",
            branch()
        );
        let mut index = repo.cherrypick_commit(&commit, &onto, 0, None)?;
        if index.has_conflicts() {
            let mut files = Vec::new();
            for conflict in index.conflicts()? {
                let conflict = conflict?;
                if let Some(entry) = conflict.our.or(conflict.their).or(conflict.ancestor) {
                    files.push(String::from_utf8_lossy(&entry.path).into_owned());
                }
            }
            bail!(
                "'{branch}' conflicts with HEAD in {files}; resolve it with `git rebase HEAD {branch}` in the source repository, switch back, then rerun over sync",
                branch = branch(),
                files = files.join(", ")
            );
        }
        let tree = repo.find_tree(index.write_tree_to(repo)?)?;
        // The other side may already hold the same change.
        if tree.id() == onto.tree_id() {
            continue;
        }
        let message = commit
            .message()
            .context("host commit message is not UTF-8")?;
        let rewritten = replay(repo, &commit, tree.id(), onto.id(), message)?;
        onto = repo.find_commit(rewritten)?;
    }
    // Checkouts compare against the commits they recorded; keep those from `git gc`.
    repo.reference(
        &format!("refs/over/rebased/{old}"),
        old,
        true,
        "over sync: kept for checkout bases",
    )?;
    repo.reference_matching(&reference(), onto.id(), true, old, "over sync: rebase")?;
    Ok(())
}

/// The source repositories behind `roots`, once each.
fn repositories<'a>(roots: impl Iterator<Item = &'a Path>) -> Result<Vec<Repository>> {
    let mut found = BTreeMap::new();
    for root in roots {
        // An overlay outside Git has no host branch; reconciliation reports it itself.
        if let Ok((repo, _)) = super::git::discover_source(root) {
            found.entry(repo.path().to_path_buf()).or_insert(repo);
        }
    }
    Ok(found.into_values().collect())
}

/// Bring every host branch behind `roots` up to date with its `HEAD`.
pub(crate) fn rebase_all<'a>(roots: impl Iterator<Item = &'a Path>) -> Result<()> {
    for repo in repositories(roots)? {
        rebase(&repo)?;
    }
    Ok(())
}

/// Bring every `HEAD` behind `roots` up to its host branch.
pub(crate) fn integrate_all<'a>(roots: impl Iterator<Item = &'a Path>) -> Result<()> {
    for repo in repositories(roots)? {
        integrate(&repo)?;
    }
    Ok(())
}

/// `git commit-tree` keeps the original author and signs when the user asked for it.
fn replay(
    repo: &Repository,
    original: &Commit<'_>,
    tree: Oid,
    parent: Oid,
    message: &str,
) -> Result<Oid> {
    let author = original.author();
    let mut command = crate::actions::git::commit::command(repo)?;
    command
        .env("GIT_AUTHOR_NAME", author.name().unwrap_or_default())
        .env("GIT_AUTHOR_EMAIL", author.email().unwrap_or_default())
        .env(
            "GIT_AUTHOR_DATE",
            format!(
                "@{} {}{:02}{:02}",
                author.when().seconds(),
                if author.when().offset_minutes() < 0 {
                    '-'
                } else {
                    '+'
                },
                author.when().offset_minutes().abs() / 60,
                author.when().offset_minutes().abs() % 60
            ),
        )
        .arg("commit-tree")
        .arg(tree.to_string())
        .arg("-p")
        .arg(parent.to_string())
        .arg("-m")
        .arg(message.trim_end());
    let signing = crate::actions::git::commit::command(repo)?
        .args(["config", "--type=bool", "--get", "commit.gpgSign"])
        .output()?;
    if signing.stdout == b"true\n" {
        command.arg("-S");
    }
    let output = command.output().context("could not execute Git")?;
    ensure!(
        output.status.success(),
        "could not rebase '{}': {}",
        branch(),
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(Oid::from_str(String::from_utf8(output.stdout)?.trim())?)
}

/// What [`absorb`] changed, to finish or undo after the fast-forward.
#[derive(Default)]
struct Absorbed {
    previous: Vec<IndexEntry>,
    added: Vec<std::path::PathBuf>,
    /// Unedited source files, still to be brought to their committed content.
    stale: Vec<std::path::PathBuf>,
}

/// Stage the source files Git would needlessly refuse to fast-forward over. `over add
/// --crypt` writes protection attributes to the source worktree, after which Git sees
/// unedited files as modified, and the attributes themselves as local changes although
/// they are exactly what the commit records.
fn absorb(repo: &Repository) -> Result<Absorbed> {
    let workdir = repo.workdir().context("source has no worktree")?;
    let head = repo.head()?.peel_to_tree()?;
    let new = tip(repo)?.tree()?;
    // The file itself: the handle can carry a private, in-memory index.
    let mut index = Index::open(&repo.path().join("index"))?;
    let mut absorbed = Absorbed::default();
    for delta in repo
        .diff_tree_to_tree(Some(&head), Some(&new), None)?
        .deltas()
    {
        let Some(path) = delta.new_file().path() else {
            continue;
        };
        let Ok(entry) = new.get_path(path) else {
            continue;
        };
        let old = head
            .get_path(path)
            .ok()
            .map(|old| (old.id(), old.filemode()));
        let indexed = index.get_path(path, 0);
        // Something staged by hand is for Git to report, not to replace.
        if indexed
            .as_ref()
            .map(|indexed| (indexed.id, indexed.mode as i32))
            != old
        {
            continue;
        }
        let Ok(Some(current)) = super::snapshot::source_worktree_entry(repo, path) else {
            continue;
        };
        let committed = current == (entry.id(), entry.filemode());
        // Compared raw too: a newly protected file no longer cleans to what HEAD holds.
        let unedited = old.is_some_and(|old| {
            current == old
                || std::fs::read(workdir.join(path))
                    .and_then(|bytes| {
                        Oid::hash_object(git2::ObjectType::Blob, &bytes)
                            .map_err(std::io::Error::other)
                    })
                    .is_ok_and(|raw| raw == old.0)
        });
        if !committed && !unedited {
            continue;
        }
        if !committed {
            absorbed.stale.push(path.to_path_buf());
        }
        match &indexed {
            Some(indexed) => absorbed.previous.push(copy(indexed)),
            None => absorbed.added.push(path.to_path_buf()),
        }
        // Without file statistics: Git would take the old ones to mean the source
        // file already holds the new content, and never write it.
        let staged = crate::utils::index_entry(
            super::git::encode_index_path(path)?,
            entry.id(),
            entry.filemode() as u32,
        );
        index.add(&staged)?;
    }
    index.write()?;
    Ok(absorbed)
}

fn restore(repo: &Repository, absorbed: &Absorbed) -> Result<()> {
    let mut index = Index::open(&repo.path().join("index"))?;
    for entry in &absorbed.previous {
        index.add(entry)?;
    }
    for path in &absorbed.added {
        index.remove_path(path)?;
    }
    index.write()?;
    Ok(())
}

/// Fast-forward `HEAD`, and the source files with it, to the host branch.
pub(crate) fn integrate(repo: &Repository) -> Result<()> {
    if !matches!(position(repo)?, Position::Ahead(_)) {
        return Ok(());
    }
    let absorbed = absorb(repo)?;
    let mut command = crate::actions::git::commit::command(repo)?;
    command.args([
        "merge",
        "--ff-only",
        "--no-autostash",
        "--quiet",
        &reference(),
    ]);
    let output = command.output().context("could not execute Git")?;
    if !output.status.success() {
        restore(repo, &absorbed)?;
        bail!(
            "could not fast-forward to '{}': {}",
            branch(),
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    if !absorbed.stale.is_empty() {
        let mut command = crate::actions::git::commit::command(repo)?;
        command
            .args(["--literal-pathspecs", "checkout", "--quiet", "HEAD", "--"])
            .args(&absorbed.stale);
        let output = command.output().context("could not execute Git")?;
        ensure!(
            output.status.success(),
            "could not update source files after fast-forwarding: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod testing {
    use std::path::Path;

    /// Fast-forward `HEAD` after every `over commit`, as `over sync` would, for tests about
    /// what a commit records rather than about when it reaches the source files.
    pub(crate) fn integrate_on_commit(source: &Path) {
        let repo = git2::Repository::open(source).unwrap();
        let hooks = repo.path().join("hooks");
        std::fs::create_dir_all(&hooks).unwrap();
        let hook = hooks.join("post-commit");
        std::fs::write(
            &hook,
            // Over's private index must not leak into the merge.
            "#!/bin/sh\nunset GIT_INDEX_FILE\n\
             git merge --quiet --ff-only --no-autostash \"$(git for-each-ref --format='%(refname)' refs/heads/host/)\"\n",
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }
}
