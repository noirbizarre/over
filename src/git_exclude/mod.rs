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
//! [`unreconcile_desired`] removes only the current worktree's contribution.
//! Unapply retains that protection when decrypted destinations remain, so
//! retained plaintext does not become visible to host Git discovery.
//! [`diagnose_protection`] is `over status`'s read-only counterpart: it shares
//! the write path's expectations so the two cannot drift apart, but never opens
//! the exclude file for writing.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result};
use git2::Repository;

pub mod tracked;

use crate::actions::partial::{self, BlockState};
use crate::desired::{DesiredEntry, DesiredTree, MaterializationIntent, Provenance};
use crate::materialize::virtual_checkout::{git, state};
use crate::ui;

/// One managed target discovered from a [`DesiredTree`], paired with the name
/// of the overlay that manages it — used to key its own, independent exclude block.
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

/// Outcome of a [`reconcile_desired`] pass, across however many (repository,
/// overlay) groups its targets landed in.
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
            overlay: entry.provenance.overlay().to_string(),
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
                        overlay: entry.provenance.overlay().to_string(),
                    });
                }
                continue;
            }
            let Provenance::Overlay {
                source,
                default_branch,
                ..
            } = &entry.provenance
            else {
                unreachable!(
                    "only entries tracked in the overlay tree (Provenance::Overlay) reach this point"
                )
            };
            let (repo, managed) = git::discover_source(source, default_branch.as_deref())?;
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
                    .child(&path)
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
                    overlay: entry.provenance.overlay().to_string(),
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

/// Discover the git repository enclosing `target`, if any.
///
/// Starts from `target.parent()`, **never** `target` itself: for
/// `Checkout`/`VirtualCheckout` entries `target` is a directory that may
/// itself contain a nested `.git` (a declared repository) — discovering
/// from `target` would find that nested repo instead of the *parent* one
/// this module needs to exclude the whole checkout from.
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

/// Replace an exclude file computed from `current`, never truncating it.
///
/// Linked worktrees share this file and it holds the user's own lines, so a
/// concurrent writer must get an error instead of being silently overwritten.
fn publish_exclude(path: &Path, current: &str, updated: &str) -> Result<()> {
    // An exclude file kept elsewhere (with dotfiles) is edited where it lives.
    let path = fs::canonicalize(path).unwrap_or_else(|_| path.to_owned());
    let expected = path.exists().then_some(current.as_bytes());
    crate::document_edit::publish(&path, expected, updated.as_bytes())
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
    let marker = exclude_marker(&repo, entry.provenance.overlay())?;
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
        publish_exclude(&path, &current, &updated)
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
/// [`discover_desired_groups`].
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

/// Write one block per (enclosing repository, overlay) pair, so overlays that
/// target the same repository never touch each other's block.
///
/// Scaffolding entries are discovery anchors, so an entirely ignored overlay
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
                .entry((key.clone(), entry.provenance.overlay().to_string()))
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
                .entry((entry.provenance.overlay(), entry.target.as_path()))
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
    Ok(entry.access.child(relative).fs)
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

/// Repair only malformed blocks (`over doctor --fix`, #149): the marker lines of
/// `over`'s own block are rewritten, while drifted or missing blocks are left to
/// `over apply`. Expectations cover the artifacts currently on disk, and each
/// worktree's marker is repaired independently.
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
    let (repos, groups, _) = discover_desired_groups(desired)?;
    let mut report = ExcludeReport::default();
    for (repo_key, overlay) in groups.keys() {
        let repo = &repos[repo_key];
        remove_group_block(repo, overlay, &mut report)?;
    }

    Ok(report)
}

/// What a (repository, overlay) group's exclude block *should* contain —
/// computed once, shared by the write path ([`reconcile_expectation`]) and the
/// read-only [`diagnose_protection`] so the two can never drift apart.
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
        publish_exclude(
            &exclude_path,
            &current,
            &mark_worktree_format(content, &expectation.marker),
        )?;
        report.updated.push(exclude_path);
    }

    Ok(())
}

fn malformed_marker(current: &str, marker: &str, overlay: &str) -> bool {
    matches!(partial::find_block(current, marker), BlockState::Malformed)
        || (marker.starts_with("exclude-worktree:")
            && matches!(
                partial::find_block(current, &format!("exclude:{overlay}")),
                BlockState::Malformed
            ))
}

/// Outcome of a [`repair_existing_batch`] pass — `over doctor --fix` (#149).
#[derive(Debug, Clone, Default)]
pub struct RepairReport {
    /// `(exclude_path, overlay)` pairs whose malformed block was stripped
    /// and rewritten as a fresh, well-formed one.
    pub repaired: Vec<(PathBuf, String)>,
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
            publish_exclude(
                &expectation.exclude_path,
                &current,
                &partial::strip_block_markers(&current, &legacy_marker),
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

    publish_exclude(
        exclude_path,
        &current,
        &mark_worktree_format(repaired_content, &expectation.marker),
    )?;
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
/// [`unreconcile_desired`] calls this once per (repo, overlay) group without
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
            publish_exclude(
                &exclude_path,
                &current,
                &partial::remove_block(&current, &marker),
            )?;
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
                default_branch: None,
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
                entry.provenance.overlay() == overlay
                    && (entry.target == target
                        || (entry.intent.is_virtual_checkout()
                            && target.starts_with(&entry.target)))
            })
            .max_by_key(|entry| entry.target.components().count())
    }

    #[test]
    fn an_exclude_file_changed_since_it_was_read_is_not_overwritten() {
        let td = tempfile::tempdir().unwrap();
        let path = td.path().join("exclude");
        fs::write(&path, "added meanwhile\n").unwrap();

        assert!(publish_exclude(&path, "read earlier\n", "updated\n").is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "added meanwhile\n");
    }

    #[cfg(unix)]
    #[test]
    fn a_linked_exclude_file_stays_a_link() {
        let td = tempfile::tempdir().unwrap();
        let real = td.path().join("real");
        let link = td.path().join("exclude");
        fs::write(&real, "old\n").unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();

        publish_exclude(&link, "old\n", "new\n").unwrap();
        assert!(link.is_symlink());
        assert_eq!(fs::read_to_string(&real).unwrap(), "new\n");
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

    fn tree(targets: &[(&PathBuf, &str)]) -> DesiredTree {
        DesiredTree::from_entries(
            targets
                .iter()
                .map(|(target, overlay)| symlink_file(target.to_path_buf(), overlay))
                .collect(),
        )
    }

    fn apply(targets: &[(&PathBuf, &str)]) -> ExcludeReport {
        reconcile_desired(&tree(targets)).unwrap()
    }

    fn unapply(targets: &[(&PathBuf, &str)]) -> ExcludeReport {
        unreconcile_desired(&tree(targets)).unwrap()
    }

    fn repair(targets: &[(&PathBuf, &str)]) -> RepairReport {
        repair_existing_batch(&[&tree(targets)]).unwrap()
    }

    fn diagnose(desired: &DesiredTree) -> ProtectionDiagnosis {
        let mut diagnoses = diagnose_protection(desired).unwrap();
        assert_eq!(diagnoses.len(), 1);
        diagnoses.remove(0)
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
        assert!(diagnose(&desired).missing.is_empty());
        assert!(
            !exclude.exists(),
            "diagnosis must not create the exclude file"
        );
        let stale = partial::append_block("# handwritten\n", "exclude:demo", "/old");
        fs::write(&exclude, &stale).unwrap();
        assert!(
            repair_existing_batch(&[&desired])
                .unwrap()
                .repaired
                .is_empty()
        );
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
        assert_eq!(diagnose(&desired).missing, [PathBuf::from("present")]);
        assert_eq!(exclude_content(&repo), before);
        let exclude = repo.commondir().join("info/exclude");
        fs::write(
            &exclude,
            partial::append_block(&before, "exclude:demo", "/present"),
        )
        .unwrap();
        assert!(diagnose(&desired).missing.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn dangling_symlinks_still_require_exclusions() {
        let (td, _) = temp_git_repo();
        let target = td.path().join("dangling");
        std::os::unix::fs::symlink(td.path().join("missing"), &target).unwrap();
        let desired = DesiredTree::from_entries(vec![symlink_file(target, "demo")]);
        assert_eq!(diagnose(&desired).missing, [PathBuf::from("dangling")]);
    }

    #[test]
    fn existing_nested_checkouts_are_excluded_only_in_the_parent_repository() {
        let (td, parent) = temp_git_repo();
        let nested = td.path().join("nested");
        let child = Repository::init(&nested).unwrap();
        let desired =
            DesiredTree::from_entries(vec![entry(nested, "demo", MaterializationIntent::Checkout)]);
        let diagnosis = diagnose(&desired);
        assert_eq!(
            diagnosis.workdir,
            parent.workdir().unwrap().canonicalize().unwrap()
        );
        assert_eq!(diagnosis.missing, [PathBuf::from("nested")]);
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

    // ── writing blocks: core block lifecycle ───────────────────────────────────

    #[test]
    fn a_symlinked_file_is_excluded_as_a_single_line() {
        let (td, repo) = temp_git_repo();
        let target = td.path().join("dotfile");
        fs::write(&target, "content").unwrap();

        let targets = [(&target, "demo")];
        let report = apply(&targets);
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

        let targets = [(&dir, "demo")];
        apply(&targets);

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

        apply(&[(&managed, "demo")]);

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

        let report = apply(&[(&target, "demo")]);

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

        apply(&[(&a, "one")]);
        apply(&[(&b, "two")]);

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

        apply(&[(&a, "one")]);
        apply(&[(&b, "two")]);

        // Reconciling "one" again with the same single target is a no-op —
        // "two"'s block and the hand-written line must survive untouched.
        apply(&[(&a, "one")]);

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

        apply(&[(&target, "demo")]);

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
        let empty = repo
            .find_tree(repo.index().unwrap().write_tree().unwrap())
            .unwrap();
        repo.commit(Some("HEAD"), &sig, &sig, "init", &empty, &[])
            .unwrap();
        let main = td.path().join("a");
        fs::write(&main, "a").unwrap();
        // The pre-upgrade block has no worktree ownership and must survive migration.
        apply(&[(&main, "demo")]);
        let linked = td.path().join("linked");
        repo.worktree("linked", &linked, None).unwrap();
        let other = linked.join("b");
        fs::write(&other, "b").unwrap();
        apply(&[(&other, "demo")]);
        apply(&[(&main, "demo")]);
        for target in [&main, &other] {
            assert!(diagnose(&tree(&[(target, "demo")])).missing.is_empty());
        }
        unapply(&[(&main, "demo")]);
        let content = exclude_content(&repo);
        assert!(content.contains("/a\n") && content.contains("/b\n"));
        unapply(&[(&other, "demo")]);
        let content = exclude_content(&repo);
        assert!(content.contains("/a\n"));
        assert!(!content.contains("/b\n"));
    }

    #[test]
    fn linked_worktrees_keep_independent_contributions_across_lifecycle() {
        let (td, repo) = temp_git_repo();
        let sig = git2::Signature::now("test", "test@example.com").unwrap();
        let empty = repo
            .find_tree(repo.index().unwrap().write_tree().unwrap())
            .unwrap();
        repo.commit(Some("HEAD"), &sig, &sig, "init", &empty, &[])
            .unwrap();
        let linked = td.path().join("linked");
        repo.worktree("linked", &linked, None).unwrap();
        let a = td.path().join("a");
        let b = linked.join("b");
        fs::write(&a, "a").unwrap();
        fs::write(&b, "b").unwrap();
        apply(&[(&a, "demo")]);
        apply(&[(&b, "demo")]);
        let expected = exclude_content(&repo);
        assert!(
            expected.contains("/a\n") && expected.contains("/b\n"),
            "{expected}"
        );
        assert!(repo.is_path_ignored(Path::new("a")).unwrap());
        let linked_repo = Repository::open(&linked).unwrap();
        assert!(linked_repo.is_path_ignored(Path::new("b")).unwrap());
        assert!(apply(&[(&a, "demo"), (&b, "demo")]).updated.is_empty());
        let path = repo.commondir().join("info/exclude");
        let main_marker = exclude_marker(&repo, "demo").unwrap();
        let broken = expected.replace(&format!("# <<< over: {main_marker} <<<\n"), "");
        fs::write(&path, &broken).unwrap();
        repair(&[(&a, "demo")]);
        assert!(exclude_content(&repo).contains("/b\n"));
        // Repair preserves orphaned lines because a broken marker cannot establish ownership.
        fs::write(&path, &expected).unwrap();
        apply(&[(&b, "demo")]);
        let content = exclude_content(&repo);
        assert!(content.contains("/a\n"));
        assert!(content.contains("/b\n"));
        unapply(&[(&a, "demo")]);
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

        reconcile_desired(&DesiredTree::from_entries(vec![entry(
            nested_dir.clone(),
            "demo",
            MaterializationIntent::Checkout,
        )]))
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

        apply(&[(&a, "demo"), (&b, "demo")]);
        assert!(exclude_content(&repo).contains("/b"));

        // "b" removed from the overlay's desired set.
        apply(&[(&a, "demo")]);

        let content = exclude_content(&repo);
        assert!(content.contains("/a"));
        assert!(!content.contains("/b"));
    }

    #[test]
    fn a_malformed_block_is_left_untouched_and_reported() {
        let (td, repo) = temp_git_repo();
        let exclude_path = repo.commondir().join("info").join("exclude");
        fs::create_dir_all(exclude_path.parent().unwrap()).unwrap();
        fs::write(&exclude_path, "# >>> over: exclude:demo >>>\n/stray\n").unwrap();

        let a = td.path().join("a");
        fs::write(&a, "a").unwrap();

        let report = apply(&[(&a, "demo")]);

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

        apply(&[(&link, "demo")]);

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

        let targets = [(&a, "demo")];
        apply(&targets);
        assert!(exclude_content(&repo).contains("exclude:demo"));

        let report = unapply(&targets);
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

        let targets = [(&a, "demo")];
        apply(&targets);
        assert!(exclude_content(&repo).contains("exclude:demo"));

        fs::remove_file(&a).unwrap();
        let report = unapply(&targets);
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

        apply(&[(&a, "one")]);
        apply(&[(&b, "two")]);

        unapply(&[(&a, "one")]);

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
        let report = unapply(&[(&a, "demo")]);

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

        let report = unapply(&[(&a, "demo")]);

        assert_eq!(report.malformed.len(), 1);
        assert!(report.updated.is_empty());
        let content = exclude_content(&repo);
        assert_eq!(content, "# >>> over: exclude:demo >>>\n/stray\n");
    }

    // ── diagnose_protection: over status (#148) ────────────────────────────

    #[test]
    fn diagnosis_reports_what_git_does_not_ignore_without_writing() {
        let (td, repo) = temp_git_repo();
        let a = td.path().join("a");
        let tracked = td.path().join("tracked");
        fs::write(&a, "a").unwrap();
        fs::write(&tracked, "content").unwrap();
        let mut index = repo.index().unwrap();
        index.add_path(Path::new("tracked")).unwrap();
        index.write().unwrap();
        let before = exclude_content(&repo);
        let desired = tree(&[(&a, "demo"), (&tracked, "demo")]);

        let diagnosis = diagnose(&desired);
        assert_eq!(diagnosis.missing, [PathBuf::from("a")]);
        assert_eq!(diagnosis.tracked, [PathBuf::from("tracked")]);
        assert!(!diagnosis.malformed);
        assert_eq!(exclude_content(&repo), before);

        reconcile_desired(&desired).unwrap();
        let diagnosis = diagnose(&desired);
        assert!(diagnosis.missing.is_empty());
        assert_eq!(diagnosis.tracked, [PathBuf::from("tracked")]);
    }

    #[test]
    fn diagnosis_reports_a_malformed_block_and_leaves_it_untouched() {
        let (td, repo) = temp_git_repo();
        let exclude_path = repo.commondir().join("info").join("exclude");
        let stray = "# >>> over: exclude:demo >>>\n/stray\n";
        fs::write(&exclude_path, stray).unwrap();
        let a = td.path().join("a");
        fs::write(&a, "a").unwrap();

        assert!(diagnose(&tree(&[(&a, "demo")])).malformed);
        assert_eq!(exclude_content(&repo), stray);
    }

    // ── bare enclosing repositories are skipped, never an error ─────────

    #[test]
    fn a_target_inside_a_bare_repository_is_skipped_not_an_error() {
        // A real, observed layout: a bare-repo-plus-worktrees setup, where
        // a target lands directly in the bare repo's own directory (used
        // purely as an object store, never checked out) rather than in
        // one of its linked worktrees. There's no working tree there for
        // a block to affect.
        let td = TempDir::new().unwrap();
        git2::Repository::init_bare(td.path()).unwrap();
        let target = td.path().join("some-file");
        fs::write(&target, "x").unwrap();

        let targets = [(&target, "demo")];

        assert!(diagnose_protection(&tree(&targets)).unwrap().is_empty());
        assert!(apply(&targets).updated.is_empty());
        assert!(repair(&targets).repaired.is_empty());
        assert!(unapply(&targets).updated.is_empty());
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
        let targets = [(&a, "demo")];

        let report = repair(&targets);
        assert_eq!(report.repaired.len(), 1);
        assert_eq!(report.repaired[0].1, "demo");

        // The stray begin marker is gone (the stray content line under it
        // is *not* touched — only marker lines are stripped), and a fresh
        // well-formed block with the current expected content is appended.
        assert_eq!(
            exclude_content(&repo),
            "unrelated\n/stray-stale-line\n# >>> over: exclude:demo >>>\n/a\n# <<< over: exclude:demo <<<\n"
        );

        assert!(diagnose(&tree(&targets)).missing.is_empty());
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
        let targets = [(&a, "demo")];

        let report = repair(&targets);
        assert_eq!(report.repaired.len(), 1);
        assert_eq!(exclude_content(&repo), "stray\n");
    }

    #[test]
    fn repair_never_touches_a_group_that_is_not_malformed() {
        let (td, repo) = temp_git_repo();
        let a = td.path().join("a");
        fs::write(&a, "a").unwrap();
        let targets = [(&a, "demo")];
        // A well-formed, matching block — status `Ok`.
        apply(&targets);
        let before = exclude_content(&repo);

        let report = repair(&targets);
        assert!(report.repaired.is_empty());
        assert_eq!(exclude_content(&repo), before);
    }

    #[test]
    fn repair_never_touches_a_modified_block() {
        let (td, repo) = temp_git_repo();
        let a = td.path().join("a");
        fs::write(&a, "a").unwrap();
        let targets = [(&a, "demo")];
        apply(&targets);
        // Hand-edit the block's content without touching the markers —
        // `Modified`, not `Malformed`.
        let exclude_path = repo.commondir().join("info").join("exclude");
        fs::write(
            &exclude_path,
            "# >>> over: exclude:demo >>>\n/something-else\n# <<< over: exclude:demo <<<\n",
        )
        .unwrap();
        let before = exclude_content(&repo);

        let report = repair(&targets);
        assert!(report.repaired.is_empty());
        assert_eq!(exclude_content(&repo), before);
    }

    #[test]
    fn repair_is_a_no_op_when_the_exclude_file_does_not_exist() {
        let (td, _repo) = temp_git_repo();
        let a = td.path().join("a");
        fs::write(&a, "a").unwrap();
        let targets = [(&a, "demo")];

        let report = repair(&targets);
        assert!(report.repaired.is_empty());
    }
}
