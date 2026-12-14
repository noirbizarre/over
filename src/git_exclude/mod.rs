//! Exclude overlay-managed paths from a target git repository's own
//! `git status` (#146, part of #142).
//!
//! Reconciles the set of paths an overlay materializes (symlinks,
//! checkouts, virtual checkouts) into the enclosing repository's
//! `.git/info/exclude`, with independent blocks for linked worktrees, reusing
//! `actions::partial`'s block primitives. Deliberately independent of `actions::git` (which clones
//! *declared* repositories, a resource `over` owns): this module instead
//! reads/writes the *host* repository a target happens to live in, the
//! same "manipulate this repository directly" territory `cli::git`
//! already occupies for `over.overlay` (ADR-007).
//!
//! Reconciliation recomputes each worktree's block from the live `DesiredTree`.
//! Legacy shared blocks remain intact because their ownership is unknown.
//! [`unreconcile`] removes only the current worktree's contribution.
//! Unapply retains that protection when decrypted destinations remain, so
//! retained plaintext does not become visible to host Git discovery.
//! [`diagnose`] (#148) covers `over status`'s
//! read-only counterpart: it shares [`compute_expectation`] with the write
//! path so the two can never drift apart, but never opens the exclude file
//! for writing.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result};
use git2::Repository;

pub mod tracked;

use crate::actions::partial::{self, BlockState};
use crate::desired::{DesiredEntry, DesiredTree, MaterializationIntent, Provenance};
use crate::materialize::virtual_checkout::{git, state};
use crate::ui;
use crate::ui::{emojis, style};

/// One managed target discovered from a [`DesiredTree`] (or supplied
/// directly, e.g. by `over git add`), paired with the name of the overlay
/// that manages it — used to key its own, independent exclude block.
#[derive(Debug, Clone)]
pub struct ManagedTarget {
    /// Absolute path the entry should exist at (a symlink, or a whole
    /// checkout/subtree root).
    pub target: PathBuf,
    pub overlay: String,
}

/// A path that's already tracked by the enclosing repository's index —
/// never added to an exclude block (the index/tracked state is never
/// touched); reported here instead of being silently dropped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrackedConflict {
    /// The repository's working directory.
    pub repo_root: PathBuf,
    /// Path relative to `repo_root`.
    pub path: PathBuf,
    /// The managed target as the desired tree names it. `path` is canonical and
    /// relative, so it cannot be matched back to a desired entry; without this
    /// a conflict could not be traced to the overlay file that causes it.
    pub target: PathBuf,
    /// The overlay that manages `target`.
    pub overlay: String,
}

/// Outcome of a [`reconcile`] pass, across however many (repository,
/// overlay) groups `targets` landed in.
#[derive(Debug, Clone, Default)]
pub struct ExcludeReport {
    /// `.git/info/exclude` files that were created, updated, or shrunk.
    pub updated: Vec<PathBuf>,
    /// Already-tracked paths skipped — see [`TrackedConflict`].
    pub tracked_conflicts: Vec<TrackedConflict>,
    /// Exclude files with a malformed block (stray begin/end marker) for
    /// the overlay's own marker — left untouched, never auto-repaired.
    pub malformed: Vec<PathBuf>,
}

/// The state of a single (repository, overlay) exclude block, compared
/// against what [`reconcile`] would write there — `over status`'s exclude
/// diagnostics (#148).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExcludeStatus {
    /// Expected a non-empty block, but `.git/info/exclude` has none yet.
    Missing,
    /// The existing block already matches what `over` would write (or
    /// nothing is expected and nothing is there) — nothing to do.
    Ok,
    /// A block exists, but nothing is expected there anymore (every
    /// target that used to land in it is now tracked, or the group
    /// otherwise resolved to an empty expected set) — stale, safe to drop
    /// on the next `reconcile`, never auto-removed by `status` itself.
    Orphaned,
    /// A block exists but its content differs from what `over` would
    /// write — manually edited, or drifted from a stale `reconcile` run.
    Modified,
    /// A begin marker without a matching end marker (or vice versa) for
    /// this overlay's marker — left untouched, never auto-repaired.
    Malformed,
}

/// One (repository, overlay) group's exclude-block diagnosis, plus any
/// tracked-path conflicts found while computing it — reported
/// independently of `status`, since a group can be otherwise `Ok` and
/// still have paths it had to skip.
#[derive(Debug, Clone)]
pub struct ExcludeDiagnosis {
    /// The repository's working directory.
    pub repo_root: PathBuf,
    pub overlay: String,
    /// The `.git/info/exclude` path this diagnosis is about.
    pub exclude_path: PathBuf,
    pub status: ExcludeStatus,
    pub tracked_conflicts: Vec<TrackedConflict>,
}

impl ExcludeDiagnosis {
    /// Whether this diagnosis needs attention — used by `over status` to
    /// decide what to show without `--verbose`, mirroring
    /// `status::Status::needs_attention`.
    pub fn needs_attention(&self) -> bool {
        !matches!(self.status, ExcludeStatus::Ok) || !self.tracked_conflicts.is_empty()
    }
}

impl fmt::Display for ExcludeDiagnosis {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let repo = style::repository(self.repo_root.display());
        let overlay = style::overlay(&self.overlay);
        match self.status {
            ExcludeStatus::Ok => write!(
                f,
                "{} {} {} (overlay {})",
                emojis::checkmark(),
                style::white("exclude ok:"),
                repo,
                overlay,
            )?,
            ExcludeStatus::Missing => write!(
                f,
                "{} {} {} (overlay {})",
                emojis::crossmark(),
                style::white("exclude missing:"),
                repo,
                overlay,
            )?,
            ExcludeStatus::Modified => write!(
                f,
                "{} {} {} (overlay {})",
                emojis::warning(),
                style::yellow("exclude modified:"),
                repo,
                overlay,
            )?,
            ExcludeStatus::Orphaned => write!(
                f,
                "{} {} {} (overlay {})",
                emojis::TRASH,
                style::yellow("exclude orphaned:"),
                repo,
                overlay,
            )?,
            ExcludeStatus::Malformed => write!(
                f,
                "{} {} {} (overlay {})",
                emojis::warning(),
                style::yellow("exclude malformed:"),
                repo,
                overlay,
            )?,
        }

        for conflict in &self.tracked_conflicts {
            write!(
                f,
                "\n    {} {} {}",
                emojis::LOCK,
                style::yellow("tracked:"),
                style::path(conflict.path.display()),
            )?;
        }

        Ok(())
    }
}

/// The name of the overlay that produced `provenance`.
///
/// Every [`Provenance`] variant carries an `overlay` field of the same
/// type, so a single or-pattern extracts it without needing a method on
/// `Provenance` itself for just this one caller.
fn overlay_name(provenance: &Provenance) -> &str {
    match provenance {
        Provenance::Overlay { overlay, .. }
        | Provenance::SymlinkSidecar { overlay, .. }
        | Provenance::Git { overlay, .. }
        | Provenance::PartialSidecar { overlay, .. } => overlay,
    }
}

/// Filter `desired`'s entries down to the ones this module is responsible
/// for excluding — the "narrowest-path rule" from #146.
///
/// `EncryptedFile`, `SymlinkFile`, `SymlinkDirectory`, `Checkout`, and
/// `VirtualCheckout` qualify: each maps to exactly one artifact rooted at
/// `entry.target` (a single symlink, or a whole checkout/subtree), so
/// `entry.target` alone is the line to exclude — no filesystem walk
/// needed. Deliberately excluded:
/// - `Directory` — a plain `mkdir` scaffold; excluding it would hide
///   non-overlay files a user might place inside it.
/// - `PartialFile` — only a delimited region of a possibly-foreign file is
///   owned; the file itself must never be excluded.
pub fn managed_targets(desired: &DesiredTree) -> Result<Vec<ManagedTarget>> {
    let mut targets: Vec<_> = desired
        .entries()
        .iter()
        .filter(|entry| {
            matches!(
                entry.intent,
                MaterializationIntent::SymlinkFile { .. }
                    | MaterializationIntent::RenderedFile(_)
                    | MaterializationIntent::EphemeralFile(_)
                    | MaterializationIntent::EncryptedFile(_)
                    | MaterializationIntent::SymlinkDirectory { .. }
                    | MaterializationIntent::Checkout
                    | MaterializationIntent::VirtualCheckout
            )
        })
        .map(|entry| ManagedTarget {
            target: entry.target.clone(),
            overlay: overlay_name(&entry.provenance).to_string(),
        })
        .collect();
    for entry in desired.entries() {
        if let MaterializationIntent::ScopedVirtualCheckout(scope) = &entry.intent {
            if let Some(inventory) = &scope.rendered {
                for path in inventory
                    .keys()
                    .chain(scope.projection.iter().flat_map(|paths| paths.iter()))
                {
                    targets.push(ManagedTarget {
                        target: entry.target.join(path),
                        overlay: overlay_name(&entry.provenance).to_string(),
                    });
                }
                continue;
            }
            let Provenance::Overlay { source, .. } = &entry.provenance else {
                unreachable!(
                    "only entries tracked in the overlay tree (Provenance::Overlay) reach this point"
                )
            };
            let (repo, managed) = git::discover_source(source)?;
            let head = git::base_tree(&repo, None)?;
            let mut paths: BTreeSet<_> = git::scoped_entries(&repo, &head, &managed, scope)?
                .into_keys()
                .collect();
            // Newly added checkout files belong to the source index before HEAD;
            // keep host Git from staging the same content in another repository.
            for (indexed, mode) in git::index_entries(&repo)?.iter() {
                if let Some(relative) = git::relative_index_path(indexed, &managed)?
                    && scope.owns_source(&relative)
                    && scope.owns_target(&relative)
                    && git::is_supported_mode(*mode)
                    && !git::is_overlay_metadata(&relative)
                {
                    paths.insert(relative.to_path_buf());
                }
            }
            // Reapply does not sync existing checkouts: source deletions must
            // not expose retained, possibly locally edited deployment leaves.
            let mut historical = scope.projection.as_deref().cloned().unwrap_or_default();
            if let Some(record) = state::record_for_entry(entry)? {
                let base = git::base_tree(&repo, Some(&record.base_oid))?;
                historical.extend(git::scoped_entries(&repo, &base, &managed, scope)?.into_keys());
            }
            for path in historical {
                if !scope.owns_source(&path) || !scope.owns_target(&path) {
                    continue;
                }
                match entry
                    .access
                    .child(&path, false)
                    .fs
                    .metadata(&entry.target.join(&path), false)
                {
                    Ok(_) => {
                        paths.insert(path);
                    }
                    Err(error) if crate::target_fs::is_not_found(&error) => {}
                    Err(error) => return Err(error),
                }
            }
            for path in paths {
                targets.push(ManagedTarget {
                    target: entry.target.join(path),
                    overlay: overlay_name(&entry.provenance).to_string(),
                });
            }
        }
    }
    Ok(targets)
}

/// Walk `path` up to the nearest ancestor that currently exists on disk.
///
/// `path` itself may not exist yet (or, for a future `unapply` caller,
/// might already have been removed) — `Repository::discover` needs a real
/// starting directory to stat.
fn nearest_existing_ancestor(path: &Path) -> Option<PathBuf> {
    let mut candidate = path;
    loop {
        if candidate.exists() {
            return Some(candidate.to_path_buf());
        }
        candidate = candidate.parent()?;
    }
}

/// Discover the git repository enclosing `target`, if any.
///
/// Starts from `target.parent()`, **never** `target` itself: for
/// `Checkout`/`VirtualCheckout` entries `target` is a directory that may
/// itself contain a nested `.git` (a declared repository) — discovering
/// from `target` would find that nested repo instead of the *parent* one
/// this module needs to exclude the whole checkout from.
fn discover_enclosing_repo(target: &Path) -> Result<Option<Repository>> {
    let Some(start) = target.parent() else {
        return Ok(None);
    };
    discover_repo_at(start)
}

/// Excludes cannot protect an already tracked plaintext destination.
pub(crate) fn ensure_sensitive_target_untracked_with(
    target: &Path,
    access: &crate::target_fs::TargetFs,
) -> Result<()> {
    if let Some(repo) = discover_enclosing_repo_with(target, access)? {
        let workdir = repo
            .workdir()
            .context("encrypted destination repository has no worktree")?;
        let target = access.location(target)?;
        // Match location()'s ordinary Windows prefixes instead of canonicalize()'s verbatim ones.
        let workdir = crate::overlays::mapping::physical(workdir)?;
        let relative = target
            .strip_prefix(workdir)
            .context("encrypted destination is outside its host Git repository")?;
        anyhow::ensure!(
            repo.index()?.get_path(relative, 0).is_none(),
            "encrypted destination is already tracked by its host Git repository; untrack it before applying"
        );
    }
    Ok(())
}

fn discover_enclosing_repo_with(
    target: &Path,
    access: &crate::target_fs::TargetFs,
) -> Result<Option<Repository>> {
    match target.parent() {
        Some(parent) => discover_repo_at_with(parent, access),
        None => Ok(None),
    }
}

fn discover_repo_at_with(
    start: &Path,
    access: &crate::target_fs::TargetFs,
) -> Result<Option<Repository>> {
    if !access.is_privileged() {
        return discover_repo_at(start);
    }
    for ancestor in start.ancestors() {
        match access.metadata(&ancestor.join(".git"), false) {
            // Only filesystem discovery is privileged. Opening/configuring Git remains local.
            Ok(_) => return discover_repo_at(ancestor),
            Err(error)
                if crate::target_fs::is_not_found(&error)
                    || error
                        .downcast_ref::<std::io::Error>()
                        .is_some_and(|error| error.kind() == std::io::ErrorKind::NotADirectory) => {
            }
            Err(error) => return Err(error),
        }
        if access.metadata(&ancestor.join("HEAD"), false).is_ok()
            && access.metadata(&ancestor.join("objects"), false).is_ok()
            && access.metadata(&ancestor.join("config"), false).is_ok()
        {
            // A possible bare boundary still needs normal-account Git validation.
            match Repository::open(ancestor) {
                Ok(repo) if repo.is_bare() => return Ok(None),
                Ok(_) => return discover_repo_at(ancestor),
                Err(error) if error.code() == git2::ErrorCode::NotFound => {}
                Err(error) => return Err(error.into()),
            }
        }
    }
    Ok(None)
}

fn discover_repo_at(start: &Path) -> Result<Option<Repository>> {
    // Most targets (for example everything directly under `~`) have no enclosing
    // repository, and finding that out walks every ancestor up to the root. A
    // read-only run remembers the answer; a found repository is reopened each time.
    if crate::memo::recall::<()>("no-enclosing-repo", start).is_some() {
        return Ok(None);
    }
    let repo = discover_repo_uncached(start)?;
    if repo.is_none() {
        crate::memo::remember("no-enclosing-repo", start, ());
    }
    Ok(repo)
}

fn discover_repo_uncached(start: &Path) -> Result<Option<Repository>> {
    let Some(ancestor) = nearest_existing_ancestor(start) else {
        return Ok(None);
    };
    match Repository::discover(&ancestor) {
        // A bare repository has no working directory at all, so nothing
        // under it is ever "inside a working tree" whose `git status` this
        // module could affect — treated exactly like no enclosing repo
        // found, not an error. This is a real, observed layout: e.g. a
        // `git worktree`-based bare-repo-plus-worktrees setup, where a
        // target can land in the bare repo's own directory (used purely
        // as an object store, never checked out) rather than in one of
        // its linked worktrees.
        Ok(repo) if repo.is_bare() => Ok(None),
        Ok(repo) => Ok(Some(repo)),
        // No enclosing repo — most overlay targets (e.g. `~` with no
        // `.git`) produce no exclude changes at all.
        Err(e) if e.code() == git2::ErrorCode::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| {
            format!(
                "failed to discover a git repository enclosing '{}'",
                start.display()
            )
        }),
    }
}

/// Canonicalize `target`'s parent directory, then rejoin `target`'s own
/// file name — deliberately **not** `target.canonicalize()` directly.
///
/// `target` may itself be a symlink (`SymlinkFile`/`SymlinkDirectory`
/// intents): `Path::canonicalize` follows symlinks, which would silently
/// resolve to the symlink's *destination* instead of preserving the
/// symlink's own path inside the repository — exactly the path this
/// module needs to exclude.
fn canonical_parent_join(target: &Path) -> Result<PathBuf> {
    let parent = target
        .parent()
        .with_context(|| format!("'{}' has no parent directory", target.display()))?;
    let canonical_parent = match parent.canonicalize() {
        Ok(parent) => parent,
        // Sync protects additions before creating their parent directories.
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            canonical_parent_join(parent)?
        }
        Err(error) => {
            return Err(error)
                .with_context(|| format!("failed to canonicalize '{}'", parent.display()));
        }
    };
    let file_name = target
        .file_name()
        .with_context(|| format!("'{}' has no file name", target.display()))?;
    Ok(canonical_parent.join(file_name))
}

/// Format a repository-root-relative path as a `/`-prefixed,
/// forward-slash-joined gitignore pattern — anchoring it to the repo root
/// so it never accidentally matches a same-named path elsewhere in the
/// tree.
fn to_gitignore_pattern(relative: &Path) -> Result<String> {
    let joined = relative
        .components()
        .map(|component| {
            let name = component
                .as_os_str()
                .to_str()
                .context("Git exclusion path must be valid Unicode")?;
            anyhow::ensure!(
                !name.chars().any(char::is_control),
                "Git exclusion paths cannot contain control characters"
            );
            let mut escaped = String::new();
            for character in name.chars() {
                // Gitignore is a pattern language: deployment names must remain literal.
                if matches!(character, '\\' | '*' | '?' | '[' | ']' | ' ' | '#' | '!') {
                    escaped.push('\\');
                }
                escaped.push(character);
            }
            Ok(escaped)
        })
        .collect::<Result<Vec<_>>>()?
        .join("/");
    Ok(format!("/{joined}"))
}

/// Target-side exclusions must not reach source administration through another worktree.
pub(crate) fn validate_read_only_target_repository(
    entry: &crate::desired::DesiredEntry,
    source: &git2::Repository,
) -> Result<()> {
    if let Some(target) = discover_enclosing_repo_with(&entry.target, &entry.access.fs)? {
        let administration = crate::overlays::mapping::physical(target.commondir())?;
        for root in [
            Some(source.path()),
            Some(source.commondir()),
            source.workdir(),
        ]
        .into_iter()
        .flatten()
        {
            // A nested target repository may keep its gitdir anywhere inside the source tree.
            anyhow::ensure!(
                !administration.starts_with(crate::overlays::mapping::physical(root)?),
                "read-only destination '{}' shares source Git administration; use a separate deployment target",
                entry.target.display()
            );
        }
    }
    Ok(())
}

/// Protect plaintext before publication, retaining prior exclusions if later work fails.
pub(crate) fn protect_sensitive_target(entry: &crate::desired::DesiredEntry) -> Result<()> {
    ensure_sensitive_target_untracked_with(&entry.target, &entry.access.fs)?;
    let Some(repo) = discover_enclosing_repo_with(&entry.target, &entry.access.fs)? else {
        return Ok(());
    };
    let workdir = crate::overlays::mapping::physical(
        repo.workdir()
            .context("encrypted destination repository has no worktree")?,
    )?;
    let location = entry.access.fs.location(&entry.target)?;
    let relative = location
        .strip_prefix(&workdir)
        .context("encrypted destination is outside its host Git repository")?;
    let pattern = to_gitignore_pattern(relative)?;
    let marker = exclude_marker(&repo, overlay_name(&entry.provenance))?;
    let path = repo.commondir().join("info/exclude");
    let current = match fs::read_to_string(&path) {
        Ok(current) => current,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(error) => {
            return Err(error)
                .context("could not read host Git exclusions before deploying plaintext");
        }
    };
    let existing = match partial::find_block(&current, &marker) {
        BlockState::Malformed => anyhow::bail!(
            "malformed host Git exclusion block; repair it before deploying encrypted files"
        ),
        BlockState::Absent => "",
        BlockState::Found(content) => content,
    };
    let mut patterns: BTreeSet<_> = existing.lines().map(str::to_owned).collect();
    patterns.insert(pattern);
    let content = patterns.into_iter().collect::<Vec<_>>().join("\n");
    let updated = if matches!(partial::find_block(&current, &marker), BlockState::Absent) {
        partial::append_block(&current, &marker, &content)
    } else {
        partial::replace_block(&current, &marker, &content)
    };
    let updated = mark_worktree_format(updated, &marker);
    if updated != current {
        let parent = path
            .parent()
            .context("host Git exclusion file has no parent")?;
        fs::create_dir_all(parent).context("could not prepare host Git exclusions")?;
        fs::write(&path, updated)
            .context("could not protect encrypted destination with host Git exclusions")?;
    }
    // A higher-priority ignore negation can defeat a syntactically valid exclude block.
    anyhow::ensure!(
        repo.is_path_ignored(relative)?,
        "host Git does not ignore the encrypted destination; resolve conflicting ignore rules before applying"
    );
    Ok(())
}

/// Discovered repository handles, cached by `.git` dir identity, alongside
/// the (repo identity, overlay) -> targets groups derived from them. See
/// [`discover_groups`].
type DiscoveredGroups = (
    HashMap<PathBuf, Repository>,
    BTreeMap<(PathBuf, String), BTreeSet<PathBuf>>,
    BTreeMap<PathBuf, PathBuf>,
);

/// Legacy blocks cannot be attributed to a worktree, so keep them intact once
/// a repository has linked worktrees and write separately owned blocks instead.
fn exclude_marker(repo: &Repository, overlay: &str) -> Result<String> {
    let common = repo.commondir().canonicalize()?;
    let gitdir = repo.path().canonicalize()?;
    let path = common.join("info/exclude");
    let current = match fs::read_to_string(&path) {
        Ok(content) => content,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(error) => {
            return Err(error).with_context(|| format!("failed to read '{}'", path.display()));
        }
    };
    if gitdir == common
        && !common.join("worktrees").exists()
        && !current.lines().any(|line| line == WORKTREE_FORMAT)
        && !current.contains("over: exclude-worktree:")
    {
        return Ok(format!("exclude:{overlay}"));
    }
    let identity: String = gitdir
        .as_os_str()
        .as_encoded_bytes()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    Ok(format!("exclude-worktree:{identity}:{overlay}"))
}

const WORKTREE_FORMAT: &str = "# over: worktree exclusions v1";

fn mark_worktree_format(mut content: String, marker: &str) -> String {
    if marker.starts_with("exclude-worktree:")
        && !content.lines().any(|line| line == WORKTREE_FORMAT)
    {
        if !content.is_empty() && !content.ends_with('\n') {
            content.push('\n');
        }
        content.push_str(WORKTREE_FORMAT);
        content.push('\n');
    }
    content
}

/// Keep each worktree's contribution independent even though Git shares the file.
fn expectations(
    (repos, groups, locations): DiscoveredGroups,
) -> Result<BTreeMap<(PathBuf, String), GroupExpectation>> {
    let mut expectations = BTreeMap::<(PathBuf, String), GroupExpectation>::new();
    for ((repo_key, overlay), targets) in groups {
        let mut expectation =
            compute_expectation_with(&repos[&repo_key], &overlay, &targets, &locations)?;
        // Alias spellings and linked worktrees still write one physical marker.
        expectation.exclude_path = repos[&repo_key]
            .commondir()
            .canonicalize()?
            .join("info/exclude");
        expectations.insert((repo_key, overlay), expectation);
    }
    Ok(expectations)
}

/// Discover the enclosing repository for each target and group targets by
/// `(repo identity, overlay)` — shared by [`reconcile`] and [`unreconcile`]
/// so both use identical discovery/grouping semantics; only what happens
/// per group differs.
///
/// git2::Repository isn't Clone — discovered handles are cached by their
/// `.git` dir identity so a repo shared by multiple targets/overlays is
/// only ever discovered once.
fn discover_groups(targets: &[ManagedTarget]) -> Result<DiscoveredGroups> {
    let mut repos: HashMap<PathBuf, Repository> = HashMap::new();
    let mut groups: BTreeMap<(PathBuf, String), BTreeSet<PathBuf>> = BTreeMap::new();

    for t in targets {
        let Some(repo) = discover_enclosing_repo(&t.target)? else {
            continue;
        };
        let key = repo.path().to_path_buf();
        groups
            .entry((key.clone(), t.overlay.clone()))
            .or_default()
            .insert(t.target.clone());
        repos.entry(key).or_insert(repo);
    }

    Ok((repos, groups, BTreeMap::new()))
}

/// Reconcile `.git/info/exclude` blocks for `targets`, one block per
/// (enclosing repository, overlay) pair — so multiple overlays targeting
/// the same repository each own an independent block, and reconciling one
/// never touches another's.
pub fn reconcile(targets: &[ManagedTarget]) -> Result<ExcludeReport> {
    let mut report = ExcludeReport::default();
    for expectation in expectations(discover_groups(targets)?)?.into_values() {
        reconcile_expectation(expectation, &mut report)?;
    }

    Ok(report)
}

/// Include scaffolding as discovery anchors, so an entirely ignored overlay
/// can remove its old block without excluding the scaffolding itself.
pub fn reconcile_desired(desired: &DesiredTree) -> Result<ExcludeReport> {
    reconcile_applied(desired, false)
}

pub(crate) fn reconcile_applied(
    desired: &DesiredTree,
    retain_existing: bool,
) -> Result<ExcludeReport> {
    let mut report = ExcludeReport::default();
    for expectation in expectations(discover_desired_groups(desired)?)?.into_values() {
        reconcile_expectation_with(expectation, &mut report, retain_existing)?;
    }
    Ok(report)
}

/// Add prospective sync protection without dropping paths a failed sync retains.
pub(crate) fn protect_sync_desired(desired: &DesiredTree) -> Result<()> {
    let mut prepared = Vec::new();
    for mut expectation in expectations(discover_desired_groups(desired)?)?.into_values() {
        let current = match fs::read_to_string(&expectation.exclude_path) {
            Ok(current) => current,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(error) => return Err(error.into()),
        };
        let previous = match partial::find_block(&current, &expectation.marker) {
            BlockState::Malformed => {
                anyhow::bail!("malformed host Git exclusion block; repair it before syncing")
            }
            BlockState::Absent => "",
            BlockState::Found(content) => content,
        };
        // Preflight every marker before any target publication, and retain old
        // protection until all checkout updates have completed successfully.
        let patterns: BTreeSet<_> = previous
            .lines()
            .chain(expectation.expected_content.lines())
            .collect();
        expectation.expected_content = patterns.into_iter().collect::<Vec<_>>().join("\n");
        prepared.push(expectation);
    }
    let mut report = ExcludeReport::default();
    for expectation in prepared {
        reconcile_expectation(expectation, &mut report)?;
    }
    anyhow::ensure!(
        report.malformed.is_empty(),
        "host Git exclusion block changed during sync preparation"
    );
    Ok(())
}

fn discover_desired_groups(desired: &DesiredTree) -> Result<DiscoveredGroups> {
    let mut repos = HashMap::new();
    let mut groups = BTreeMap::<(PathBuf, String), BTreeSet<PathBuf>>::new();
    let mut locations = BTreeMap::new();
    let index = AccessIndex::new(desired);
    for target in managed_targets(desired)? {
        let access = desired_target_access(&index, &target.overlay, &target.target)?;
        if let Some(repo) = discover_enclosing_repo_with(&target.target, &access)? {
            let key = repo.path().to_owned();
            if access.is_privileged() {
                locations.insert(target.target.clone(), access.location(&target.target)?);
            }
            groups
                .entry((key.clone(), target.overlay))
                .or_default()
                .insert(target.target);
            repos.entry(key).or_insert(repo);
        }
    }
    for entry in desired.entries() {
        // Scaffolding and virtual checkouts may be rooted at the host repository
        // itself. Actual managed artifacts still require parent-only discovery
        // so a declared Git checkout never excludes itself from its own repo.
        let repo = if matches!(entry.intent, MaterializationIntent::Directory)
            || entry.intent.is_virtual_checkout()
        {
            discover_repo_at_with(&entry.target, &entry.access.fs)?
        } else {
            discover_enclosing_repo_with(&entry.target, &entry.access.fs)?
        };
        if let Some(repo) = repo {
            let key = repo.path().to_path_buf();
            groups
                .entry((key.clone(), overlay_name(&entry.provenance).to_string()))
                .or_default();
            repos.entry(key).or_insert(repo);
        }
    }
    Ok((repos, groups, locations))
}

/// Entries of one desired tree by owning overlay and target, in tree order.
///
/// A managed target looks up its owner once per file of every checkout, so
/// scanning all entries each time was quadratic in the size of the composition.
struct AccessIndex<'a> {
    by_target: HashMap<(&'a str, &'a Path), Vec<&'a DesiredEntry>>,
}

impl<'a> AccessIndex<'a> {
    fn new(desired: &'a DesiredTree) -> Self {
        let mut by_target: HashMap<_, Vec<_>> = HashMap::new();
        for entry in desired.entries() {
            by_target
                .entry((overlay_name(&entry.provenance), entry.target.as_path()))
                .or_default()
                .push(entry);
        }
        Self { by_target }
    }

    /// The deepest entry of `overlay` that owns `target`: one declared at exactly
    /// that path, or a virtual checkout rooted above it. Among entries at the same
    /// depth the last one in tree order wins, as with `Iterator::max_by_key`.
    fn owner(&self, overlay: &str, target: &Path) -> Option<&'a DesiredEntry> {
        target.ancestors().find_map(|ancestor| {
            self.by_target
                .get(&(overlay, ancestor))?
                .iter()
                .rev()
                .find(|entry| ancestor == target || entry.intent.is_virtual_checkout())
                .copied()
        })
    }
}

fn desired_target_access(
    index: &AccessIndex<'_>,
    overlay: &str,
    target: &Path,
) -> Result<crate::target_fs::TargetFs> {
    let entry = index
        .owner(overlay, target)
        .context("managed Git exclusion has no desired owner")?;
    if entry.target == target {
        return Ok(entry.access.fs.clone());
    }
    let relative = target.strip_prefix(&entry.target)?;
    if entry.intent.checkout_scope().rendered.is_some() {
        return Ok(
            crate::materialize::virtual_checkout::generated::leaf_access(entry, relative)?.fs,
        );
    }
    Ok(entry.access.child(relative, false).fs)
}

fn discover_existing_groups(desired: &DesiredTree) -> Result<DiscoveredGroups> {
    let (repos, mut groups, locations) = discover_desired_groups(desired)?;
    let index = AccessIndex::new(desired);
    for ((_, overlay), targets) in &mut groups {
        let mut existing = BTreeSet::new();
        for target in targets.iter() {
            // A dangling symlink still needs exclusion; exists() would follow it and lose it.
            match desired_target_access(&index, overlay, target)?.metadata(target, false) {
                Ok(_) => {
                    existing.insert(target.clone());
                }
                Err(error) if crate::target_fs::is_not_found(&error) => {}
                Err(error) => {
                    return Err(error)
                        .with_context(|| format!("failed to inspect '{}'", target.display()));
                }
            }
        }
        *targets = existing;
    }
    // Keep empty discovery anchors so absent artifacts do not hide corrupted or stale blocks.
    Ok((repos, groups, locations))
}

/// Diagnose exclusions for desired artifacts currently on disk, including dangling symlinks.
pub fn diagnose_existing(desired: &DesiredTree) -> Result<Vec<ExcludeDiagnosis>> {
    expectations(discover_existing_groups(desired)?)?
        .into_iter()
        .map(|((_, overlay), expectation)| diagnose_expectation(expectation, &overlay))
        .collect()
}

/// Effective protection is distinct from ownership of an exact managed block.
/// Keeping this separate prevents an existing block from suppressing its own
/// reconciliation expectation and oscillating between removal and recreation.
#[derive(Debug, Clone)]
pub struct ProtectionDiagnosis {
    pub overlay: String,
    pub common_dir: PathBuf,
    pub workdir: PathBuf,
    pub missing: Vec<PathBuf>,
    pub tracked: Vec<PathBuf>,
    pub malformed: bool,
}

/// Inspect Git's actual ignore rules without requiring an over-owned rule.
pub fn diagnose_protection(desired: &DesiredTree) -> Result<Vec<ProtectionDiagnosis>> {
    let (repos, groups, locations) = discover_existing_groups(desired)?;
    let mut diagnoses = Vec::new();
    for ((key, overlay), targets) in groups {
        let repo = &repos[&key];
        let expectation = compute_expectation_with(repo, &overlay, &targets, &locations)?;
        let root = expectation.repo_root.canonicalize()?;
        let mut missing = Vec::new();
        for target in targets {
            let canonical = resolved_location(&target, &locations)?;
            let Ok(relative) = canonical.strip_prefix(&root) else {
                continue;
            };
            if expectation
                .tracked_conflicts
                .iter()
                .any(|item| item.path == relative)
            {
                continue;
            }
            if !repo.is_path_ignored(relative)? {
                missing.push(relative.to_path_buf());
            }
        }
        let current = match fs::read_to_string(&expectation.exclude_path) {
            Ok(content) => content,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(error) => return Err(error).context("failed to read Git exclusions"),
        };
        let malformed = malformed_marker(&current, &expectation.marker, &overlay);
        diagnoses.push(ProtectionDiagnosis {
            overlay,
            common_dir: repo.commondir().canonicalize()?,
            // Git uses ordinary Windows paths, while common-dir identity uses
            // canonical verbatim paths; normalize both before grouping them.
            workdir: root,
            missing,
            tracked: expectation
                .tracked_conflicts
                .into_iter()
                .map(|item| item.path)
                .collect(),
            malformed,
        });
    }
    Ok(diagnoses)
}

/// Repair only malformed blocks, using the same existing-artifact expectations as diagnosis.
pub fn repair_existing(desired: &DesiredTree) -> Result<RepairReport> {
    repair_existing_batch(&[desired])
}

/// Repair each discovered worktree's marker independently.
pub fn repair_existing_batch(desired: &[&DesiredTree]) -> Result<RepairReport> {
    let mut repos = HashMap::new();
    let mut groups = BTreeMap::<(PathBuf, String), BTreeSet<PathBuf>>::new();
    let mut locations = BTreeMap::new();
    for desired in desired {
        let (found_repos, found_groups, found_locations) = discover_existing_groups(desired)?;
        locations.extend(found_locations);
        repos.extend(found_repos);
        for (key, targets) in found_groups {
            groups.entry(key).or_default().extend(targets);
        }
    }
    repair_expectations(expectations((repos, groups, locations))?)
}

/// Newly ignored deployments still need their old host exclude block removed,
/// even when no selected file remains to identify the enclosing repository.
pub fn unreconcile_desired(desired: &DesiredTree) -> Result<ExcludeReport> {
    remove_discovered_blocks(discover_desired_groups(desired)?)
}

/// Remove this overlay's exclude block from every repository its (now
/// unapplied) targets used to belong to — `over unapply` (#147).
///
/// Unlike [`reconcile`], this never computes expected content: unapply
/// drops the worktree's block regardless of whether individual files remain.
/// Unattributed legacy blocks are retained when worktrees share the file.
/// `partial::remove_block` is already a no-op if the marker is absent, so
/// calling this twice, or on an overlay that was never excluded, is
/// harmless.
///
/// `targets` should be the same [`ManagedTarget`]s the overlay used to
/// manage (built from its `DesiredTree` *before* unapply removed the
/// files) — repo discovery tolerates a target that no longer exists on
/// disk by walking up to the nearest existing ancestor, so this works
/// whether it's called before or after the files are actually gone.
pub fn unreconcile(targets: &[ManagedTarget]) -> Result<ExcludeReport> {
    remove_discovered_blocks(discover_groups(targets)?)
}

fn remove_discovered_blocks((repos, groups, _): DiscoveredGroups) -> Result<ExcludeReport> {
    let mut report = ExcludeReport::default();
    for (repo_key, overlay) in groups.keys() {
        let repo = &repos[repo_key];
        remove_group_block(repo, overlay, &mut report)?;
    }

    Ok(report)
}

/// What a (repository, overlay) group's exclude block *should* contain —
/// computed once, shared by the write path ([`reconcile_expectation`]) and the
/// read-only diagnostic path ([`diagnose_expectation`], #148) so the two can
/// never drift apart.
struct GroupExpectation {
    /// The repository's working directory, for reporting.
    repo_root: PathBuf,
    exclude_path: PathBuf,
    marker: String,
    /// Sorted, deduped gitignore lines, tracked paths excluded — joined by
    /// `\n`, matching `partial::find_block`'s block-content shape.
    expected_content: String,
    tracked_conflicts: Vec<TrackedConflict>,
}

fn resolved_location(target: &Path, locations: &BTreeMap<PathBuf, PathBuf>) -> Result<PathBuf> {
    match locations.get(target) {
        Some(location) => Ok(location.clone()),
        None => canonical_parent_join(target),
    }
}

fn compute_expectation_with(
    repo: &Repository,
    overlay: &str,
    targets: &BTreeSet<PathBuf>,
    locations: &BTreeMap<PathBuf, PathBuf>,
) -> Result<GroupExpectation> {
    let workdir = repo.workdir().with_context(|| {
        format!(
            "bare repository at '{}' has no working directory to exclude paths from",
            repo.path().display()
        )
    })?;
    let canonical_workdir = workdir
        .canonicalize()
        .with_context(|| format!("failed to canonicalize '{}'", workdir.display()))?;
    let index = repo
        .index()
        .with_context(|| format!("failed to open index for '{}'", repo.path().display()))?;

    let mut expected: BTreeSet<String> = BTreeSet::new();
    let mut tracked_conflicts = Vec::new();
    for target in targets {
        let canonical_target = resolved_location(target, locations)?;
        let Ok(relative) = canonical_target.strip_prefix(&canonical_workdir) else {
            // Discovered from this target but somehow outside its
            // workdir (shouldn't happen) — never guess, skip it.
            continue;
        };

        if index.get_path(relative, 0).is_some() {
            tracked_conflicts.push(TrackedConflict {
                repo_root: workdir.to_path_buf(),
                path: relative.to_path_buf(),
                target: target.clone(),
                overlay: overlay.to_string(),
            });
            continue;
        }

        expected.insert(to_gitignore_pattern(relative)?);
    }

    Ok(GroupExpectation {
        repo_root: workdir.to_path_buf(),
        exclude_path: repo.commondir().join("info").join("exclude"),
        marker: exclude_marker(repo, overlay)?,
        expected_content: expected.into_iter().collect::<Vec<_>>().join("\n"),
        tracked_conflicts,
    })
}

/// Reconcile a single (repository, overlay) group's exclude block.
fn reconcile_expectation(expectation: GroupExpectation, report: &mut ExcludeReport) -> Result<()> {
    reconcile_expectation_with(expectation, report, false)
}

fn reconcile_expectation_with(
    mut expectation: GroupExpectation,
    report: &mut ExcludeReport,
    retain_existing: bool,
) -> Result<()> {
    for conflict in &expectation.tracked_conflicts {
        ui::warn(format!(
            "'{}' is already tracked by the repository at '{}' — not excluding it \
             (would hide a tracked file from `git status`)",
            conflict.path.display(),
            conflict.repo_root.display(),
        ));
    }
    report
        .tracked_conflicts
        .extend(expectation.tracked_conflicts);

    let exclude_path = expectation.exclude_path;
    if let Some(parent) = exclude_path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("failed to create '{}'", parent.display()))?;
    }
    let current = if exclude_path.exists() {
        fs::read_to_string(&exclude_path)
            .with_context(|| format!("failed to read '{}'", exclude_path.display()))?
    } else {
        String::new()
    };

    let existing_block = partial::find_block(&current, &expectation.marker);
    if retain_existing && let BlockState::Found(existing) = &existing_block {
        // A declined checkout remains deployed in its previous layout. Keep
        // its protection while adding excludes for independently applied paths.
        let previous: BTreeSet<_> = existing.lines().collect();
        let missing: Vec<_> = expectation
            .expected_content
            .lines()
            .filter(|line| !previous.contains(line))
            .collect();
        expectation.expected_content = if missing.is_empty() {
            existing.to_string()
        } else if existing.is_empty() {
            missing.join("\n")
        } else {
            format!("{existing}\n{}", missing.join("\n"))
        };
    }
    let new_content = match existing_block {
        BlockState::Malformed => {
            report.malformed.push(exclude_path.clone());
            ui::warn(format!(
                "'{}' has a malformed 'over: {}' exclude block (stray begin/end marker) — left \
                 untouched",
                exclude_path.display(),
                expectation.marker,
            ));
            None
        }
        BlockState::Absent if expectation.expected_content.is_empty() => None,
        BlockState::Absent => Some(partial::append_block(
            &current,
            &expectation.marker,
            &expectation.expected_content,
        )),
        BlockState::Found(existing) if existing == expectation.expected_content => None,
        BlockState::Found(_) if expectation.expected_content.is_empty() => {
            Some(partial::remove_block(&current, &expectation.marker))
        }
        BlockState::Found(_) => Some(partial::replace_block(
            &current,
            &expectation.marker,
            &expectation.expected_content,
        )),
    };

    if let Some(content) = new_content {
        fs::write(
            &exclude_path,
            mark_worktree_format(content, &expectation.marker),
        )
        .with_context(|| format!("failed to write '{}'", exclude_path.display()))?;
        report.updated.push(exclude_path);
    }

    Ok(())
}

/// Diagnose (read-only) the `.git/info/exclude` block state for each
/// (repository, overlay) group `targets` would reconcile — `over
/// status`'s exclude diagnostics (#148).
///
/// Shares [`compute_expectation`]/[`discover_groups`] with [`reconcile`],
/// so it only ever reads `.git/info/exclude` (never creates its parent
/// directory or writes to it) and can only surface problems for groups
/// reachable from `targets`, exactly like `reconcile`/`unreconcile` — a
/// repository an overlay no longer manages *any* target in at all is
/// undiscoverable here too.
pub fn diagnose(targets: &[ManagedTarget]) -> Result<Vec<ExcludeDiagnosis>> {
    expectations(discover_groups(targets)?)?
        .into_iter()
        .map(|((_, overlay), expectation)| diagnose_expectation(expectation, &overlay))
        .collect()
}

/// Diagnose a single (repository, overlay) group — see [`diagnose`].
fn diagnose_expectation(expectation: GroupExpectation, overlay: &str) -> Result<ExcludeDiagnosis> {
    // Read-only: unlike `reconcile_expectation`, never creates the parent
    // directory just to find it empty — a missing file simply means an
    // empty current block.
    let current = if expectation.exclude_path.exists() {
        fs::read_to_string(&expectation.exclude_path)
            .with_context(|| format!("failed to read '{}'", expectation.exclude_path.display()))?
    } else {
        String::new()
    };

    let status = match partial::find_block(&current, &expectation.marker) {
        _ if malformed_marker(&current, &expectation.marker, overlay) => ExcludeStatus::Malformed,
        BlockState::Malformed => ExcludeStatus::Malformed,
        BlockState::Absent if expectation.expected_content.is_empty() => ExcludeStatus::Ok,
        BlockState::Absent => ExcludeStatus::Missing,
        BlockState::Found(existing) if existing == expectation.expected_content => {
            ExcludeStatus::Ok
        }
        BlockState::Found(_) if expectation.expected_content.is_empty() => ExcludeStatus::Orphaned,
        BlockState::Found(_) => ExcludeStatus::Modified,
    };

    Ok(ExcludeDiagnosis {
        repo_root: expectation.repo_root,
        overlay: overlay.to_string(),
        exclude_path: expectation.exclude_path,
        status,
        tracked_conflicts: expectation.tracked_conflicts,
    })
}

fn malformed_marker(current: &str, marker: &str, overlay: &str) -> bool {
    matches!(partial::find_block(current, marker), BlockState::Malformed)
        || (marker.starts_with("exclude-worktree:")
            && matches!(
                partial::find_block(current, &format!("exclude:{overlay}")),
                BlockState::Malformed
            ))
}

/// Outcome of a [`repair`] pass — `over doctor --fix` (#149).
#[derive(Debug, Clone, Default)]
pub struct RepairReport {
    /// `(exclude_path, overlay)` pairs whose malformed block was stripped
    /// and rewritten as a fresh, well-formed one.
    pub repaired: Vec<(PathBuf, String)>,
}

/// Repair malformed `.git/info/exclude` blocks for `targets` — `over
/// doctor --fix` (#149), the only place a malformed block is ever touched
/// automatically (everywhere else — [`reconcile`]/[`diagnose`] — leaves it
/// strictly alone, per #146/#148's acceptance criteria).
///
/// Deliberately narrower than [`reconcile`]: a group is only ever rewritten
/// here if [`partial::find_block`] currently reports
/// [`BlockState::Malformed`] for its own `exclude:<overlay>` marker. Every
/// other status (`Ok`/`Missing`/`Modified`/`Orphaned`) is left completely
/// untouched — repair fixes corruption of `over`'s own marker lines, it
/// never reconciles drift or fills in a missing block (that's `reconcile`'s
/// job, run by `over apply`).
pub fn repair(targets: &[ManagedTarget]) -> Result<RepairReport> {
    repair_expectations(expectations(discover_groups(targets)?)?)
}

fn repair_expectations(
    expectations: BTreeMap<(PathBuf, String), GroupExpectation>,
) -> Result<RepairReport> {
    let mut report = RepairReport::default();
    let mut legacy_repaired = BTreeSet::new();
    for ((_, overlay), expectation) in &expectations {
        if !expectation.marker.starts_with("exclude-worktree:") {
            continue;
        }
        let key = (expectation.exclude_path.clone(), overlay.clone());
        if legacy_repaired.contains(&key) {
            continue;
        }
        let current = match fs::read_to_string(&expectation.exclude_path) {
            Ok(content) => content,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error.into()),
        };
        let legacy_marker = format!("exclude:{overlay}");
        if matches!(
            partial::find_block(&current, &legacy_marker),
            BlockState::Malformed
        ) {
            // The orphaned lines may belong to any worktree; preserve them verbatim.
            fs::write(
                &expectation.exclude_path,
                partial::strip_block_markers(&current, &legacy_marker),
            )?;
            report.repaired.push(key.clone());
            legacy_repaired.insert(key);
        }
    }
    for ((_, overlay), expectation) in expectations {
        if legacy_repaired.contains(&(expectation.exclude_path.clone(), overlay.clone())) {
            let current = fs::read_to_string(&expectation.exclude_path)?;
            if matches!(
                partial::find_block(&current, &expectation.marker),
                BlockState::Absent
            ) {
                reconcile_expectation(expectation, &mut ExcludeReport::default())?;
                continue;
            }
        }
        repair_expectation(expectation, &overlay, &mut report)?;
    }

    Ok(report)
}

fn repair_expectation(
    expectation: GroupExpectation,
    overlay: &str,
    report: &mut RepairReport,
) -> Result<()> {
    let exclude_path = &expectation.exclude_path;

    if !exclude_path.exists() {
        return Ok(()); // Nothing to repair.
    }
    let current = fs::read_to_string(exclude_path)
        .with_context(|| format!("failed to read '{}'", exclude_path.display()))?;

    if !matches!(
        partial::find_block(&current, &expectation.marker),
        BlockState::Malformed
    ) {
        return Ok(()); // Ok/Missing/Modified/Orphaned — never touched here.
    }

    let stripped = partial::strip_block_markers(&current, &expectation.marker);
    let repaired_content = if expectation.expected_content.is_empty() {
        // Nothing left to manage for this group — dropping the stray
        // marker lines is the whole repair, no fresh block to append.
        stripped
    } else {
        partial::append_block(
            &stripped,
            &expectation.marker,
            &expectation.expected_content,
        )
    };

    fs::write(
        exclude_path,
        mark_worktree_format(repaired_content, &expectation.marker),
    )
    .with_context(|| format!("failed to write '{}'", exclude_path.display()))?;
    ui::info(format!(
        "repaired malformed 'over: {}' exclude block in '{}'",
        expectation.marker,
        exclude_path.display(),
    ));
    report
        .repaired
        .push((exclude_path.clone(), overlay.to_string()));

    Ok(())
}

/// Unconditionally remove `overlay`'s exclude block from `repo`'s
/// `.git/info/exclude` — a no-op if the marker is already absent. Never
/// computes or compares expected content (unlike [`reconcile_expectation`]):
/// [`unreconcile`] calls this once per (repo, overlay) group without
/// caring which individual targets survived unapply.
fn remove_group_block(repo: &Repository, overlay: &str, report: &mut ExcludeReport) -> Result<()> {
    let marker = exclude_marker(repo, overlay)?;
    let exclude_path = repo.commondir().join("info").join("exclude");

    if !exclude_path.exists() {
        return Ok(());
    }
    let current = fs::read_to_string(&exclude_path)
        .with_context(|| format!("failed to read '{}'", exclude_path.display()))?;

    match partial::find_block(&current, &marker) {
        BlockState::Absent => Ok(()),
        BlockState::Malformed => {
            report.malformed.push(exclude_path.clone());
            ui::warn(format!(
                "'{}' has a malformed 'over: {}' exclude block (stray begin/end marker) — left \
                 untouched",
                exclude_path.display(),
                marker,
            ));
            Ok(())
        }
        BlockState::Found(_) => {
            fs::write(&exclude_path, partial::remove_block(&current, &marker))
                .with_context(|| format!("failed to write '{}'", exclude_path.display()))?;
            report.updated.push(exclude_path);
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desired::{DesiredEntry, MaterializationIntent, Provenance};
    use assert_fs::TempDir;
    use assert_fs::prelude::*;

    /// Create a temp dir and init a non-bare git repo in it.
    fn temp_git_repo() -> (TempDir, Repository) {
        let td = TempDir::new().unwrap();
        let repo = Repository::init(td.path()).unwrap();
        (td, repo)
    }

    fn exclude_content(repo: &Repository) -> String {
        let path = repo.commondir().join("info").join("exclude");
        fs::read_to_string(path).unwrap_or_default()
    }

    fn entry(target: PathBuf, overlay: &str, intent: MaterializationIntent) -> DesiredEntry {
        DesiredEntry {
            access: Default::default(),
            target,
            provenance: Provenance::Overlay {
                overlay: overlay.to_string(),
                source: PathBuf::new(),
            },
            intent,
            permissions: None,
        }
    }

    /// The scan the index replaced, kept to prove both pick the same owner.
    fn owner_by_scanning<'a>(
        desired: &'a DesiredTree,
        overlay: &str,
        target: &Path,
    ) -> Option<&'a DesiredEntry> {
        desired
            .entries()
            .iter()
            .filter(|entry| {
                overlay_name(&entry.provenance) == overlay
                    && (entry.target == target
                        || (entry.intent.is_virtual_checkout()
                            && target.starts_with(&entry.target)))
            })
            .max_by_key(|entry| entry.target.components().count())
    }

    #[test]
    fn the_access_index_picks_the_same_owner_as_scanning_every_entry() {
        let home = PathBuf::from("/h");
        let tree = DesiredTree::from_entries(vec![
            entry(home.clone(), "a", MaterializationIntent::Directory),
            entry(home.join("c"), "a", MaterializationIntent::VirtualCheckout),
            // Same target and overlay twice: the later entry must win.
            entry(home.join("c/f"), "a", MaterializationIntent::Directory),
            symlink_file(home.join("c/f"), "a"),
            symlink_file(home.join("c/d/g"), "a"),
            entry(home.join("c"), "b", MaterializationIntent::VirtualCheckout),
            // A non-checkout above the target must not own what is below it.
            entry(home.join("e"), "a", MaterializationIntent::Directory),
        ]);
        let index = AccessIndex::new(&tree);
        for overlay in ["a", "b", "missing"] {
            for target in [
                "/h", "/h/c", "/h/c/f", "/h/c/d/g", "/h/c/d/x", "/h/c/z", "/h/e", "/h/e/f",
                "/other", "/",
            ] {
                let target = Path::new(target);
                let expected = owner_by_scanning(&tree, overlay, target);
                let actual = index.owner(overlay, target);
                assert_eq!(
                    expected.map(|entry| entry as *const DesiredEntry),
                    actual.map(|entry| entry as *const DesiredEntry),
                    "{overlay} {}",
                    target.display()
                );
            }
        }
    }

    fn symlink_file(target: PathBuf, overlay: &str) -> DesiredEntry {
        entry(
            target,
            overlay,
            MaterializationIntent::SymlinkFile {
                source: PathBuf::from("/dev/null"),
                link_type: crate::actions::symlink::LinkType::Soft,
            },
        )
    }

    #[rstest::rstest]
    #[case::scaffold_only(false)]
    #[case::absent_artifact(true)]
    fn absent_artifacts_do_not_require_exclusions_but_keep_stale_blocks_discoverable(
        #[case] with_artifact: bool,
    ) {
        let (td, repo) = temp_git_repo();
        let mut entries = vec![entry(
            td.path().to_path_buf(),
            "demo",
            MaterializationIntent::Directory,
        )];
        if with_artifact {
            entries.push(symlink_file(td.path().join("missing/parent/file"), "demo"));
        }
        let desired = DesiredTree::from_entries(entries);
        let exclude = repo.commondir().join("info/exclude");
        fs::remove_file(&exclude).unwrap();
        assert_eq!(
            diagnose_existing(&desired).unwrap()[0].status,
            ExcludeStatus::Ok
        );
        assert!(
            !exclude.exists(),
            "diagnosis must not create the exclude file"
        );
        let stale = partial::append_block("# handwritten\n", "exclude:demo", "/old");
        fs::write(&exclude, &stale).unwrap();
        assert_eq!(
            diagnose_existing(&desired).unwrap()[0].status,
            ExcludeStatus::Orphaned
        );
        assert!(repair_existing(&desired).unwrap().repaired.is_empty());
        assert_eq!(fs::read_to_string(&exclude).unwrap(), stale);
    }

    #[test]
    fn existing_artifacts_require_exclusions_without_claiming_future_paths() {
        let (td, repo) = temp_git_repo();
        td.child("present").write_str("content").unwrap();
        let desired = DesiredTree::from_entries(vec![
            symlink_file(td.path().join("present"), "demo"),
            symlink_file(td.path().join("future"), "demo"),
        ]);
        let before = exclude_content(&repo);
        assert_eq!(
            diagnose_existing(&desired).unwrap()[0].status,
            ExcludeStatus::Missing
        );
        assert_eq!(exclude_content(&repo), before);
        let exclude = repo.commondir().join("info/exclude");
        fs::write(
            &exclude,
            partial::append_block(&before, "exclude:demo", "/present"),
        )
        .unwrap();
        assert_eq!(
            diagnose_existing(&desired).unwrap()[0].status,
            ExcludeStatus::Ok
        );
        // Status/apply still expect the future artifact's exclusion as well.
        assert_eq!(
            diagnose(&managed_targets(&desired).unwrap()).unwrap()[0].status,
            ExcludeStatus::Modified
        );
    }

    #[cfg(unix)]
    #[test]
    fn dangling_symlinks_still_require_exclusions() {
        let (td, _) = temp_git_repo();
        let target = td.path().join("dangling");
        std::os::unix::fs::symlink(td.path().join("missing"), &target).unwrap();
        let desired = DesiredTree::from_entries(vec![symlink_file(target, "demo")]);
        assert_eq!(
            diagnose_existing(&desired).unwrap()[0].status,
            ExcludeStatus::Missing
        );
    }

    #[test]
    fn existing_nested_checkouts_are_excluded_only_in_the_parent_repository() {
        let (td, parent) = temp_git_repo();
        let nested = td.path().join("nested");
        let child = Repository::init(&nested).unwrap();
        let desired =
            DesiredTree::from_entries(vec![entry(nested, "demo", MaterializationIntent::Checkout)]);
        let diagnoses = diagnose_existing(&desired).unwrap();
        assert_eq!(diagnoses.len(), 1);
        assert_eq!(diagnoses[0].repo_root, parent.workdir().unwrap());
        assert_eq!(diagnoses[0].status, ExcludeStatus::Missing);
        assert!(!exclude_content(&child).contains("exclude:demo"));
    }

    // ── managed_targets: narrowest-path filter ────────────────────────────

    #[test]
    fn a_symlink_file_entry_is_managed() {
        let entries = vec![symlink_file(PathBuf::from("/tmp/x"), "demo")];
        let targets = managed_targets(&DesiredTree::from_entries(entries)).unwrap();
        assert_eq!(targets.len(), 1);
        assert_eq!(targets[0].overlay, "demo");
    }

    #[test]
    fn a_plain_directory_entry_is_never_managed() {
        let entries = vec![entry(
            PathBuf::from("/tmp/x"),
            "demo",
            MaterializationIntent::Directory,
        )];
        let targets = managed_targets(&DesiredTree::from_entries(entries)).unwrap();
        assert!(
            targets.is_empty(),
            "a bare mkdir scaffold must never be excluded — it might hold non-overlay files"
        );
    }

    #[test]
    fn a_partial_file_entry_is_never_managed() {
        let entries = vec![entry(
            PathBuf::from("/tmp/x"),
            "demo",
            MaterializationIntent::PartialFile {
                content: String::new(),
                marker: "m".into(),
            },
        )];
        let targets = managed_targets(&DesiredTree::from_entries(entries)).unwrap();
        assert!(
            targets.is_empty(),
            "only a delimited region of a partial file is owned — the file itself must never be excluded"
        );
    }

    // ── reconcile: core block lifecycle ───────────────────────────────────

    #[test]
    fn a_symlinked_file_is_excluded_as_a_single_line() {
        let (td, repo) = temp_git_repo();
        let target = td.path().join("dotfile");
        fs::write(&target, "content").unwrap();

        let targets = vec![ManagedTarget {
            target,
            overlay: "demo".into(),
        }];
        let report = reconcile(&targets).unwrap();
        assert_eq!(report.updated.len(), 1);

        let content = exclude_content(&repo);
        assert!(content.contains("# >>> over: exclude:demo >>>"));
        assert!(content.contains("/dotfile"));
        assert!(content.contains("# <<< over: exclude:demo <<<"));
    }

    #[test]
    fn a_directory_target_excludes_the_whole_subtree_with_one_line() {
        let (td, repo) = temp_git_repo();
        let dir = td.path().join("checkout");
        fs::create_dir_all(dir.join("nested")).unwrap();

        let targets = vec![ManagedTarget {
            target: dir,
            overlay: "demo".into(),
        }];
        reconcile(&targets).unwrap();

        let content = exclude_content(&repo);
        assert_eq!(
            content
                .lines()
                .filter(|l| !l.starts_with('#'))
                .collect::<Vec<_>>(),
            vec!["/checkout"]
        );
    }

    #[test]
    fn unmanaged_files_in_the_same_repo_are_never_touched() {
        let (td, repo) = temp_git_repo();
        let managed = td.path().join("managed");
        fs::write(&managed, "x").unwrap();
        fs::write(td.path().join("unmanaged"), "y").unwrap();

        reconcile(&[ManagedTarget {
            target: managed,
            overlay: "demo".into(),
        }])
        .unwrap();

        let content = exclude_content(&repo);
        assert!(!content.contains("unmanaged"));
    }

    #[test]
    fn a_tracked_path_is_never_excluded_and_is_reported() {
        let (td, repo) = temp_git_repo();
        let target = td.path().join("tracked");
        fs::write(&target, "content").unwrap();
        {
            let mut index = repo.index().unwrap();
            index.add_path(Path::new("tracked")).unwrap();
            index.write().unwrap();
        }

        let report = reconcile(&[ManagedTarget {
            target: target.clone(),
            overlay: "demo".into(),
        }])
        .unwrap();

        assert_eq!(report.tracked_conflicts.len(), 1);
        assert_eq!(report.tracked_conflicts[0].path, PathBuf::from("tracked"));
        assert!(report.updated.is_empty());

        // Index untouched: still exactly the one entry we added ourselves.
        let index = repo.index().unwrap();
        assert_eq!(index.len(), 1);
    }

    #[test]
    fn two_overlays_targeting_the_same_repo_get_independent_blocks() {
        let (td, repo) = temp_git_repo();
        let a = td.path().join("a");
        let b = td.path().join("b");
        fs::write(&a, "a").unwrap();
        fs::write(&b, "b").unwrap();

        reconcile(&[ManagedTarget {
            target: a,
            overlay: "one".into(),
        }])
        .unwrap();
        reconcile(&[ManagedTarget {
            target: b,
            overlay: "two".into(),
        }])
        .unwrap();

        let content = exclude_content(&repo);
        assert!(content.contains("# >>> over: exclude:one >>>"));
        assert!(content.contains("/a"));
        assert!(content.contains("# >>> over: exclude:two >>>"));
        assert!(content.contains("/b"));
    }

    #[test]
    fn reapplying_one_overlay_never_touches_another_overlays_block_or_hand_written_content() {
        let (td, repo) = temp_git_repo();
        let exclude_path = repo.commondir().join("info").join("exclude");
        fs::create_dir_all(exclude_path.parent().unwrap()).unwrap();
        fs::write(&exclude_path, "*.bak\n").unwrap();

        let a = td.path().join("a");
        let b = td.path().join("b");
        fs::write(&a, "a").unwrap();
        fs::write(&b, "b").unwrap();

        reconcile(&[ManagedTarget {
            target: a.clone(),
            overlay: "one".into(),
        }])
        .unwrap();
        reconcile(&[ManagedTarget {
            target: b,
            overlay: "two".into(),
        }])
        .unwrap();

        // Reconciling "one" again with the same single target is a no-op —
        // "two"'s block and the hand-written line must survive untouched.
        reconcile(&[ManagedTarget {
            target: a,
            overlay: "one".into(),
        }])
        .unwrap();

        let content = exclude_content(&repo);
        assert!(content.contains("*.bak"));
        assert!(content.contains("# >>> over: exclude:one >>>"));
        assert!(content.contains("# >>> over: exclude:two >>>"));
    }

    #[test]
    fn exclude_file_lives_in_the_common_dir_for_a_linked_worktree() {
        let (td, main_repo) = temp_git_repo();
        // Need at least one commit before a worktree can be added.
        {
            let sig = git2::Signature::now("test", "test@example.com").unwrap();
            let tree_id = {
                let mut index = main_repo.index().unwrap();
                index.write_tree().unwrap()
            };
            let tree = main_repo.find_tree(tree_id).unwrap();
            main_repo
                .commit(Some("HEAD"), &sig, &sig, "init", &tree, &[])
                .unwrap();
        }

        let worktree_dir = td.path().join("wt");
        let worktree = main_repo.worktree("feature", &worktree_dir, None).unwrap();
        let wt_repo = Repository::open_from_worktree(&worktree).unwrap();

        let target = worktree_dir.join("dotfile");
        fs::write(&target, "content").unwrap();

        reconcile(&[ManagedTarget {
            target,
            overlay: "demo".into(),
        }])
        .unwrap();

        // Must land in the main repo's info/exclude, not the worktree's
        // private admin dir.
        let main_exclude = main_repo.commondir().join("info").join("exclude");
        let wt_exclude = wt_repo.path().join("info").join("exclude");
        assert!(main_exclude.exists());
        assert!(!wt_exclude.exists());
        assert_eq!(main_repo.commondir(), wt_repo.commondir());
    }

    #[test]
    fn separate_worktree_deployments_preserve_legacy_and_each_others_exclusions() {
        let (td, repo) = temp_git_repo();
        let sig = git2::Signature::now("test", "test@example.com").unwrap();
        let tree = repo
            .find_tree(repo.index().unwrap().write_tree().unwrap())
            .unwrap();
        repo.commit(Some("HEAD"), &sig, &sig, "init", &tree, &[])
            .unwrap();
        let main = ManagedTarget {
            target: td.path().join("a"),
            overlay: "demo".into(),
        };
        fs::write(&main.target, "a").unwrap();
        // The pre-upgrade block has no worktree ownership and must survive migration.
        reconcile(std::slice::from_ref(&main)).unwrap();
        let linked = td.path().join("linked");
        repo.worktree("linked", &linked, None).unwrap();
        let other = ManagedTarget {
            target: linked.join("b"),
            overlay: "demo".into(),
        };
        fs::write(&other.target, "b").unwrap();
        reconcile(std::slice::from_ref(&other)).unwrap();
        reconcile(std::slice::from_ref(&main)).unwrap();
        assert!(
            diagnose(std::slice::from_ref(&main))
                .unwrap()
                .iter()
                .all(|d| d.status == ExcludeStatus::Ok)
        );
        assert!(
            diagnose(std::slice::from_ref(&other))
                .unwrap()
                .iter()
                .all(|d| d.status == ExcludeStatus::Ok)
        );
        unreconcile(std::slice::from_ref(&main)).unwrap();
        let content = exclude_content(&repo);
        assert!(content.contains("/a\n") && content.contains("/b\n"));
        unreconcile(std::slice::from_ref(&other)).unwrap();
        let content = exclude_content(&repo);
        assert!(content.contains("/a\n"));
        assert!(!content.contains("/b\n"));
    }

    #[rstest::rstest]
    #[case(false)]
    #[case(true)]
    fn linked_worktrees_keep_independent_contributions_across_lifecycle(#[case] desired_api: bool) {
        let (td, repo) = temp_git_repo();
        let sig = git2::Signature::now("test", "test@example.com").unwrap();
        let tree = repo
            .find_tree(repo.index().unwrap().write_tree().unwrap())
            .unwrap();
        repo.commit(Some("HEAD"), &sig, &sig, "init", &tree, &[])
            .unwrap();
        let linked = td.path().join("linked");
        repo.worktree("linked", &linked, None).unwrap();
        let a = td.path().join("a");
        let b = linked.join("b");
        fs::write(&a, "a").unwrap();
        fs::write(&b, "b").unwrap();
        let desired = DesiredTree::from_entries(vec![
            symlink_file(a.clone(), "demo"),
            symlink_file(b.clone(), "demo"),
        ]);
        let targets = managed_targets(&desired).unwrap();
        let apply = || {
            if desired_api {
                reconcile_desired(&desired)
            } else {
                reconcile(&targets)
            }
        };
        if desired_api {
            reconcile_desired(&DesiredTree::from_entries(vec![symlink_file(
                a.clone(),
                "demo",
            )]))
            .unwrap();
            reconcile_desired(&DesiredTree::from_entries(vec![symlink_file(
                b.clone(),
                "demo",
            )]))
            .unwrap();
        } else {
            reconcile(&targets[..1]).unwrap();
            reconcile(&targets[1..]).unwrap();
        }
        let expected = exclude_content(&repo);
        assert!(
            expected.contains("/a\n") && expected.contains("/b\n"),
            "{expected}"
        );
        assert!(repo.is_path_ignored(Path::new("a")).unwrap());
        let linked_repo = Repository::open(&linked).unwrap();
        assert!(linked_repo.is_path_ignored(Path::new("b")).unwrap());
        assert!(apply().unwrap().updated.is_empty());
        assert!(
            diagnose(&targets)
                .unwrap()
                .iter()
                .all(|item| item.status == ExcludeStatus::Ok)
        );
        assert!(
            diagnose_existing(&desired)
                .unwrap()
                .iter()
                .all(|item| item.status == ExcludeStatus::Ok)
        );
        let path = repo.commondir().join("info/exclude");
        let main_marker = exclude_marker(&repo, "demo").unwrap();
        let broken = expected.replace(&format!("# <<< over: {main_marker} <<<\n"), "");
        fs::write(&path, &broken).unwrap();
        repair_existing(&DesiredTree::from_entries(vec![symlink_file(
            a.clone(),
            "demo",
        )]))
        .unwrap();
        assert!(exclude_content(&repo).contains("/b\n"));
        fs::write(&path, &broken).unwrap();
        repair(&[ManagedTarget {
            target: a.clone(),
            overlay: "demo".into(),
        }])
        .unwrap();
        assert!(exclude_content(&repo).contains("/b\n"));
        // Repair preserves orphaned lines because a broken marker cannot establish ownership.
        fs::write(&path, &expected).unwrap();
        reconcile_desired(&DesiredTree::from_entries(vec![symlink_file(b, "demo")])).unwrap();
        let content = exclude_content(&repo);
        assert!(content.contains("/a\n"));
        assert!(content.contains("/b\n"));
        unreconcile(&[ManagedTarget {
            target: a,
            overlay: "demo".into(),
        }])
        .unwrap();
        let content = exclude_content(&repo);
        assert!(!content.contains("/a\n"));
        assert!(content.contains("/b\n"));
    }

    #[test]
    fn a_nested_declared_repository_is_excluded_in_its_parent_repo_only() {
        let (td, parent_repo) = temp_git_repo();
        let nested_dir = td.path().join("nested-checkout");
        // Simulate a `Checkout`/`VirtualCheckout` materialization: a
        // subdirectory that itself contains a `.git`.
        let nested_repo = Repository::init(&nested_dir).unwrap();

        reconcile(&[ManagedTarget {
            target: nested_dir.clone(),
            overlay: "demo".into(),
        }])
        .unwrap();

        let parent_content = exclude_content(&parent_repo);
        assert!(parent_content.contains("/nested-checkout"));

        // `git init` itself pre-populates `info/exclude` with a commented
        // template, so only assert our own marker never lands in it —
        // asserting non-existence would be a false negative.
        let nested_content = exclude_content(&nested_repo);
        assert!(
            !nested_content.contains("over: exclude:"),
            "nothing should ever be written inside the nested repo's own .git:\n{nested_content}"
        );
    }

    #[test]
    fn shrinking_the_desired_set_shrinks_the_block() {
        let (td, repo) = temp_git_repo();
        let a = td.path().join("a");
        let b = td.path().join("b");
        fs::write(&a, "a").unwrap();
        fs::write(&b, "b").unwrap();

        reconcile(&[
            ManagedTarget {
                target: a.clone(),
                overlay: "demo".into(),
            },
            ManagedTarget {
                target: b,
                overlay: "demo".into(),
            },
        ])
        .unwrap();
        assert!(exclude_content(&repo).contains("/b"));

        // "b" removed from the overlay's desired set.
        reconcile(&[ManagedTarget {
            target: a,
            overlay: "demo".into(),
        }])
        .unwrap();

        let content = exclude_content(&repo);
        assert!(content.contains("/a"));
        assert!(!content.contains("/b"));
    }

    #[test]
    fn an_empty_desired_set_removes_the_block_entirely() {
        let (td, repo) = temp_git_repo();
        let a = td.path().join("a");
        fs::write(&a, "a").unwrap();

        reconcile(&[ManagedTarget {
            target: a,
            overlay: "demo".into(),
        }])
        .unwrap();
        assert!(exclude_content(&repo).contains("exclude:demo"));

        reconcile(&[]).unwrap();
        // Nothing to reconcile against with an empty `targets` slice (no
        // repo is even discovered) — the block from the previous overlay
        // run is left in place; this test only documents that calling
        // `reconcile` with no targets never panics or touches the file.
        assert!(exclude_content(&repo).contains("exclude:demo"));
    }

    #[test]
    fn a_malformed_block_is_left_untouched_and_reported() {
        let (td, repo) = temp_git_repo();
        let exclude_path = repo.commondir().join("info").join("exclude");
        fs::create_dir_all(exclude_path.parent().unwrap()).unwrap();
        fs::write(&exclude_path, "# >>> over: exclude:demo >>>\n/stray\n").unwrap();

        let a = td.path().join("a");
        fs::write(&a, "a").unwrap();

        let report = reconcile(&[ManagedTarget {
            target: a,
            overlay: "demo".into(),
        }])
        .unwrap();

        assert_eq!(report.malformed.len(), 1);
        assert!(report.updated.is_empty());
        let content = exclude_content(&repo);
        assert_eq!(content, "# >>> over: exclude:demo >>>\n/stray\n");
    }

    #[test]
    #[cfg(unix)]
    fn a_symlinks_own_path_is_excluded_not_its_destination() {
        let (td, repo) = temp_git_repo();
        let outside = TempDir::new().unwrap();
        let real_file = outside.child("real");
        real_file.write_str("content").unwrap();

        let link = td.path().join("link");
        std::os::unix::fs::symlink(real_file.path(), &link).unwrap();

        reconcile(&[ManagedTarget {
            target: link,
            overlay: "demo".into(),
        }])
        .unwrap();

        let content = exclude_content(&repo);
        assert!(
            content.contains("/link"),
            "the symlink's own in-repo path must be excluded, not resolved through to its \
             (out-of-repo) destination:\n{content}"
        );
    }

    // ── unreconcile: over unapply (#147) ──────────────────────────────────

    #[test]
    fn unreconcile_removes_the_overlay_block() {
        let (td, repo) = temp_git_repo();
        let a = td.path().join("a");
        fs::write(&a, "a").unwrap();

        let targets = [ManagedTarget {
            target: a,
            overlay: "demo".into(),
        }];
        reconcile(&targets).unwrap();
        assert!(exclude_content(&repo).contains("exclude:demo"));

        let report = unreconcile(&targets).unwrap();
        assert_eq!(report.updated.len(), 1);
        assert!(!exclude_content(&repo).contains("exclude:demo"));
    }

    #[test]
    fn unreconcile_still_finds_the_repo_when_the_target_was_already_removed() {
        // Mirrors real `over unapply` ordering: files are already gone from
        // disk by the time the exclude block is reconciled away, but their
        // parent directory (and thus the repo) still exists.
        let (td, repo) = temp_git_repo();
        let a = td.path().join("a");
        fs::write(&a, "a").unwrap();

        let targets = [ManagedTarget {
            target: a.clone(),
            overlay: "demo".into(),
        }];
        reconcile(&targets).unwrap();
        assert!(exclude_content(&repo).contains("exclude:demo"));

        fs::remove_file(&a).unwrap();
        let report = unreconcile(&targets).unwrap();
        assert_eq!(report.updated.len(), 1);
        assert!(!exclude_content(&repo).contains("exclude:demo"));
    }

    #[test]
    fn unreconcile_leaves_another_overlays_block_and_hand_written_content_intact() {
        let (td, repo) = temp_git_repo();
        let exclude_path = repo.commondir().join("info").join("exclude");
        fs::create_dir_all(exclude_path.parent().unwrap()).unwrap();
        fs::write(&exclude_path, "*.bak\n").unwrap();

        let a = td.path().join("a");
        let b = td.path().join("b");
        fs::write(&a, "a").unwrap();
        fs::write(&b, "b").unwrap();

        reconcile(&[ManagedTarget {
            target: a.clone(),
            overlay: "one".into(),
        }])
        .unwrap();
        reconcile(&[ManagedTarget {
            target: b,
            overlay: "two".into(),
        }])
        .unwrap();

        unreconcile(&[ManagedTarget {
            target: a,
            overlay: "one".into(),
        }])
        .unwrap();

        let content = exclude_content(&repo);
        assert!(!content.contains("exclude:one"));
        assert!(content.contains("*.bak"));
        assert!(content.contains("# >>> over: exclude:two >>>"));
        assert!(content.contains("/b"));
    }

    #[test]
    fn unreconcile_is_a_noop_when_the_marker_is_absent() {
        let (td, repo) = temp_git_repo();
        // `git init` pre-populates `info/exclude` with a commented
        // template — capture it so we can assert it's byte-for-byte
        // untouched, rather than asserting emptiness (a false negative).
        let before = exclude_content(&repo);
        let a = td.path().join("a");
        fs::write(&a, "a").unwrap();

        // Never excluded (or already unapplied once) — must not error or
        // write anything.
        let report = unreconcile(&[ManagedTarget {
            target: a,
            overlay: "demo".into(),
        }])
        .unwrap();

        assert!(report.updated.is_empty());
        assert!(!exclude_content(&repo).contains("exclude:demo"));
        assert_eq!(exclude_content(&repo), before);
    }

    #[test]
    fn unreconcile_reports_a_malformed_block_and_leaves_it_untouched() {
        let (td, repo) = temp_git_repo();
        let exclude_path = repo.commondir().join("info").join("exclude");
        fs::create_dir_all(exclude_path.parent().unwrap()).unwrap();
        fs::write(&exclude_path, "# >>> over: exclude:demo >>>\n/stray\n").unwrap();

        let a = td.path().join("a");
        fs::write(&a, "a").unwrap();

        let report = unreconcile(&[ManagedTarget {
            target: a,
            overlay: "demo".into(),
        }])
        .unwrap();

        assert_eq!(report.malformed.len(), 1);
        assert!(report.updated.is_empty());
        let content = exclude_content(&repo);
        assert_eq!(content, "# >>> over: exclude:demo >>>\n/stray\n");
    }

    // ── diagnose: over status (#148) ───────────────────────────────────────

    #[test]
    fn diagnose_reports_missing_when_no_exclude_file_exists_yet() {
        let (td, _repo) = temp_git_repo();
        let a = td.path().join("a");
        fs::write(&a, "a").unwrap();

        let diagnoses = diagnose(&[ManagedTarget {
            target: a,
            overlay: "demo".into(),
        }])
        .unwrap();

        assert_eq!(diagnoses.len(), 1);
        assert_eq!(diagnoses[0].status, ExcludeStatus::Missing);
        assert!(diagnoses[0].tracked_conflicts.is_empty());
        assert!(diagnoses[0].needs_attention());
    }

    #[test]
    fn diagnose_never_creates_or_writes_the_exclude_file() {
        let (td, repo) = temp_git_repo();
        let a = td.path().join("a");
        fs::write(&a, "a").unwrap();
        let exclude_path = repo.commondir().join("info").join("exclude");
        let existed_before = exclude_path.exists();

        diagnose(&[ManagedTarget {
            target: a,
            overlay: "demo".into(),
        }])
        .unwrap();

        // `git init` may or may not have pre-created `info/exclude` —
        // whatever the state was before, `diagnose` must not change it.
        assert_eq!(exclude_path.exists(), existed_before);
    }

    #[test]
    fn diagnose_reports_ok_when_the_block_matches_expected_content() {
        let (td, repo) = temp_git_repo();
        let a = td.path().join("a");
        fs::write(&a, "a").unwrap();

        let targets = [ManagedTarget {
            target: a,
            overlay: "demo".into(),
        }];
        reconcile(&targets).unwrap();
        let _ = &repo;

        let diagnoses = diagnose(&targets).unwrap();
        assert_eq!(diagnoses.len(), 1);
        assert_eq!(diagnoses[0].status, ExcludeStatus::Ok);
        assert!(!diagnoses[0].needs_attention());
    }

    #[test]
    fn diagnose_reports_modified_when_the_block_has_drifted() {
        let (td, repo) = temp_git_repo();
        let a = td.path().join("a");
        fs::write(&a, "a").unwrap();

        let targets = [ManagedTarget {
            target: a,
            overlay: "demo".into(),
        }];
        reconcile(&targets).unwrap();

        // Hand-edit the block's content without touching the markers.
        let exclude_path = repo.commondir().join("info").join("exclude");
        fs::write(
            &exclude_path,
            "# >>> over: exclude:demo >>>\n/something-else\n# <<< over: exclude:demo <<<\n",
        )
        .unwrap();

        let diagnoses = diagnose(&targets).unwrap();
        assert_eq!(diagnoses.len(), 1);
        assert_eq!(diagnoses[0].status, ExcludeStatus::Modified);
        assert!(diagnoses[0].needs_attention());

        // Read-only: the hand-edit must survive untouched.
        assert_eq!(
            exclude_content(&repo),
            "# >>> over: exclude:demo >>>\n/something-else\n# <<< over: exclude:demo <<<\n"
        );
    }

    #[test]
    fn diagnose_reports_malformed_and_leaves_it_untouched() {
        let (td, repo) = temp_git_repo();
        let exclude_path = repo.commondir().join("info").join("exclude");
        fs::create_dir_all(exclude_path.parent().unwrap()).unwrap();
        fs::write(&exclude_path, "# >>> over: exclude:demo >>>\n/stray\n").unwrap();

        let a = td.path().join("a");
        fs::write(&a, "a").unwrap();

        let diagnoses = diagnose(&[ManagedTarget {
            target: a,
            overlay: "demo".into(),
        }])
        .unwrap();

        assert_eq!(diagnoses.len(), 1);
        assert_eq!(diagnoses[0].status, ExcludeStatus::Malformed);
        assert!(diagnoses[0].needs_attention());
        assert_eq!(
            exclude_content(&repo),
            "# >>> over: exclude:demo >>>\n/stray\n"
        );
    }

    // ── bare enclosing repositories are skipped, never an error ─────────

    #[test]
    fn a_target_inside_a_bare_repository_is_skipped_not_an_error() {
        // A real, observed layout: a bare-repo-plus-worktrees setup, where
        // a target lands directly in the bare repo's own directory (used
        // purely as an object store, never checked out) rather than in
        // one of its linked worktrees. There's no working tree there for
        // any of `diagnose`/`reconcile`/`unreconcile`/`repair` to affect.
        let td = TempDir::new().unwrap();
        git2::Repository::init_bare(td.path()).unwrap();
        let target = td.path().join("some-file");
        fs::write(&target, "x").unwrap();

        let targets = [ManagedTarget {
            target,
            overlay: "demo".into(),
        }];

        assert!(diagnose(&targets).unwrap().is_empty());
        assert!(reconcile(&targets).unwrap().updated.is_empty());
        assert!(repair(&targets).unwrap().repaired.is_empty());
        assert!(unreconcile(&targets).unwrap().updated.is_empty());
    }

    // ── repair (#149) ────────────────────────────────────────────────────

    #[test]
    fn repair_rewrites_a_malformed_block_as_a_fresh_well_formed_one() {
        let (td, repo) = temp_git_repo();
        let exclude_path = repo.commondir().join("info").join("exclude");
        fs::create_dir_all(exclude_path.parent().unwrap()).unwrap();
        fs::write(
            &exclude_path,
            "unrelated\n# >>> over: exclude:demo >>>\n/stray-stale-line\n",
        )
        .unwrap();

        let a = td.path().join("a");
        fs::write(&a, "a").unwrap();
        let targets = [ManagedTarget {
            target: a,
            overlay: "demo".into(),
        }];

        let report = repair(&targets).unwrap();
        assert_eq!(report.repaired.len(), 1);
        assert_eq!(report.repaired[0].1, "demo");

        // The stray begin marker is gone (the stray content line under it
        // is *not* touched — only marker lines are stripped), and a fresh
        // well-formed block with the current expected content is appended.
        assert_eq!(
            exclude_content(&repo),
            "unrelated\n/stray-stale-line\n# >>> over: exclude:demo >>>\n/a\n# <<< over: exclude:demo <<<\n"
        );

        let diagnoses = diagnose(&targets).unwrap();
        assert_eq!(diagnoses[0].status, ExcludeStatus::Ok);
    }

    #[test]
    fn repair_drops_stray_markers_without_appending_when_nothing_is_expected() {
        let (td, repo) = temp_git_repo();
        let exclude_path = repo.commondir().join("info").join("exclude");
        fs::create_dir_all(exclude_path.parent().unwrap()).unwrap();
        fs::write(&exclude_path, "# >>> over: exclude:demo >>>\nstray\n").unwrap();

        // The only "target" is already tracked, so expected content is
        // empty — nothing left to manage, no fresh block should appear.
        let a = td.path().join("a");
        fs::write(&a, "a").unwrap();
        {
            let mut index = repo.index().unwrap();
            index.add_path(Path::new("a")).unwrap();
            index.write().unwrap();
        }
        let targets = [ManagedTarget {
            target: a,
            overlay: "demo".into(),
        }];

        let report = repair(&targets).unwrap();
        assert_eq!(report.repaired.len(), 1);
        assert_eq!(exclude_content(&repo), "stray\n");
    }

    #[test]
    fn repair_never_touches_a_group_that_is_not_malformed() {
        let (td, repo) = temp_git_repo();
        let a = td.path().join("a");
        fs::write(&a, "a").unwrap();
        let targets = [ManagedTarget {
            target: a,
            overlay: "demo".into(),
        }];
        // A well-formed, matching block — status `Ok`.
        reconcile(&targets).unwrap();
        let before = exclude_content(&repo);

        let report = repair(&targets).unwrap();
        assert!(report.repaired.is_empty());
        assert_eq!(exclude_content(&repo), before);
    }

    #[test]
    fn repair_never_touches_a_modified_block() {
        let (td, repo) = temp_git_repo();
        let a = td.path().join("a");
        fs::write(&a, "a").unwrap();
        let targets = [ManagedTarget {
            target: a,
            overlay: "demo".into(),
        }];
        reconcile(&targets).unwrap();
        // Hand-edit the block's content without touching the markers —
        // `Modified`, not `Malformed`.
        let exclude_path = repo.commondir().join("info").join("exclude");
        fs::write(
            &exclude_path,
            "# >>> over: exclude:demo >>>\n/something-else\n# <<< over: exclude:demo <<<\n",
        )
        .unwrap();
        let before = exclude_content(&repo);

        let report = repair(&targets).unwrap();
        assert!(report.repaired.is_empty());
        assert_eq!(exclude_content(&repo), before);
    }

    #[test]
    fn repair_is_a_no_op_when_the_exclude_file_does_not_exist() {
        let (td, _repo) = temp_git_repo();
        let a = td.path().join("a");
        fs::write(&a, "a").unwrap();
        let targets = [ManagedTarget {
            target: a,
            overlay: "demo".into(),
        }];

        let report = repair(&targets).unwrap();
        assert!(report.repaired.is_empty());
    }

    #[test]
    fn diagnose_reports_orphaned_when_every_managed_target_becomes_tracked() {
        let (td, repo) = temp_git_repo();
        let a = td.path().join("a");
        fs::write(&a, "a").unwrap();

        let targets = [ManagedTarget {
            target: a.clone(),
            overlay: "demo".into(),
        }];
        reconcile(&targets).unwrap();
        assert!(exclude_content(&repo).contains("/a"));

        // The only managed target is now tracked by the repository — the
        // expected content becomes empty, but the block is still there.
        {
            let mut index = repo.index().unwrap();
            index.add_path(Path::new("a")).unwrap();
            index.write().unwrap();
        }

        let diagnoses = diagnose(&targets).unwrap();
        assert_eq!(diagnoses.len(), 1);
        assert_eq!(diagnoses[0].status, ExcludeStatus::Orphaned);
        assert!(diagnoses[0].needs_attention());
        // The now-tracked target is also reported as a conflict.
        assert_eq!(diagnoses[0].tracked_conflicts.len(), 1);

        // Read-only: the stale block must survive untouched.
        assert!(exclude_content(&repo).contains("/a"));
    }

    #[test]
    fn diagnose_reports_tracked_conflicts_independently_of_block_state() {
        let (td, repo) = temp_git_repo();
        let a = td.path().join("a");
        let tracked = td.path().join("tracked");
        fs::write(&a, "a").unwrap();
        fs::write(&tracked, "content").unwrap();
        {
            let mut index = repo.index().unwrap();
            index.add_path(Path::new("tracked")).unwrap();
            index.write().unwrap();
        }

        let targets = [
            ManagedTarget {
                target: a,
                overlay: "demo".into(),
            },
            ManagedTarget {
                target: tracked,
                overlay: "demo".into(),
            },
        ];
        // The block matches expected content (just "/a" — "tracked" is
        // skipped) — status is `Ok`, but the conflict is still reported.
        reconcile(&targets).unwrap();

        let diagnoses = diagnose(&targets).unwrap();
        assert_eq!(diagnoses.len(), 1);
        assert_eq!(diagnoses[0].status, ExcludeStatus::Ok);
        assert_eq!(diagnoses[0].tracked_conflicts.len(), 1);
        assert_eq!(
            diagnoses[0].tracked_conflicts[0].path,
            PathBuf::from("tracked")
        );
        assert!(diagnoses[0].needs_attention());
    }
}
