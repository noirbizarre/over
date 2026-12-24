//! Read-only overlay selection from configured ownership and invocation paths.

use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, anyhow, bail, ensure};

use crate::actions::git::association;
use crate::desired::{DesiredEntry, DesiredTree, MaterializationIntent};
use crate::exec::Context;
use crate::overlays::Overlay;
use crate::overlays::exclusions::Exclusions;
use crate::overlays::mapping::{self, ResolvedMappings, ReverseMatch, ReverseResolution};

struct Candidate {
    overlay: Overlay,
    routing: ResolvedMappings,
    tree: Result<DesiredTree>,
    deployment_blocked: bool,
}

// Declaration order is policy: weaker containment must not dilute concrete ownership.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Evidence {
    Ownership,
    Sibling,
    Target,
}

/// The source correspondence is retained for callers operating from a redirected target.
pub struct InferredOverlay {
    pub overlay: Overlay,
    pub paths: Vec<(PathBuf, ReverseMatch)>,
}

/// Preserve history's ambiguity fallback, including ambiguities that a picker cannot resolve.
#[derive(Debug)]
pub(crate) struct AmbiguousSelection(String);

impl std::fmt::Display for AmbiguousSelection {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for AmbiguousSelection {}

/// Only these failures can be resolved by deliberately choosing an overlay identity.
#[derive(Debug)]
pub(crate) struct SelectionRequired {
    /// Empty only when context is missing, allowing the CLI to discover available names lazily.
    pub candidates: Vec<String>,
    /// Recorded target operands must retain their namespace after an interactive choice.
    pub absolute_paths: bool,
    /// The ambiguity comes from the invocation directory rather than from operands, so the
    /// candidates are a guess about the user's intent; narrowing a picker to them would hide
    /// overlays the user may legitimately want (for example from the repository root).
    pub from_context: bool,
    /// Overlays that could not be resolved and were therefore left out of `candidates`; without
    /// this, a broken overlay silently vanishes from every choice offered to the user.
    pub skipped: Vec<String>,
    message: String,
}

impl std::fmt::Display for SelectionRequired {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for SelectionRequired {}

impl SelectionRequired {
    /// The form of a tie that no caller settled: the picker recognizes the candidates and
    /// `log` recognizes the ambiguity.
    fn into_error(self) -> anyhow::Error {
        let message = self.message.clone();
        anyhow::Error::new(self).context(AmbiguousSelection(message))
    }
}

/// What the evidence says about which overlay is meant. Finding it is shared by every
/// command; what to do without an obvious one is each command's own decision.
pub(crate) enum Found {
    Obvious(Box<InferredOverlay>),
    /// Equally strong candidates, which the user or the host overlay may choose between.
    Tie(SelectionRequired),
    Nothing,
}

impl Found {
    /// For callers with no way of their own to settle a tie.
    fn settled(self) -> Result<Option<InferredOverlay>> {
        match self {
            Self::Obvious(found) => Ok(Some(*found)),
            Self::Tie(tie) => Err(tie.into_error()),
            Self::Nothing => Ok(None),
        }
    }
}

pub(crate) fn missing(message: impl Into<String>) -> anyhow::Error {
    SelectionRequired {
        candidates: Vec::new(),
        absolute_paths: false,
        from_context: false,
        skipped: Vec::new(),
        message: message.into(),
    }
    .into()
}

fn compatible_candidates(constraints: &[BTreeSet<String>]) -> BTreeSet<String> {
    let Some(first) = constraints.first() else {
        return BTreeSet::new();
    };
    constraints
        .iter()
        .skip(1)
        .fold(first.clone(), |names, constraint| {
            names.intersection(constraint).cloned().collect()
        })
}

/// Infer from paths (or captured cwd when empty). Ambiguity is never absence.
pub fn infer_selection(ctx: &Context, paths: &[PathBuf]) -> Result<Option<InferredOverlay>> {
    find_overlay(ctx, paths, None, &mut false, false, true)?.settled()
}

pub(crate) fn infer_reporting_path(ctx: &Context, path: &Path) -> Result<Option<Overlay>> {
    Ok(
        find_overlay(ctx, &[path.to_path_buf()], None, &mut false, false, false)?
            .settled()?
            .map(|selection| selection.overlay),
    )
}

pub(crate) fn infer_history(ctx: &Context) -> Result<Option<Overlay>> {
    Ok(find_overlay(ctx, &[], None, &mut false, true, true)?
        .settled()?
        .map(|selection| selection.overlay))
}

/// The context every candidate overlay is examined with. Guessing must never start `sudo` on
/// its own: most candidates are overlays the command will never touch, so only an explicit
/// `--sudo` (`privileged_inspection`) may elevate, and only to read.
fn discovery(ctx: &Context) -> Context {
    let mut discovery = ctx.clone();
    // The invocation shares one helper, so a command which writes later must not start it read-only.
    discovery.writes_follow = ctx.writes_follow || !(ctx.read_only || ctx.dry_run);
    discovery.read_only = true;
    discovery
}

/// The one way to find the obvious overlay: what the named paths say and, when they end in a
/// tie, what the working directory says about the tied candidates.
fn find_overlay(
    ctx: &Context,
    paths: &[PathBuf],
    exclusions: Option<&mut Exclusions>,
    excluded_context: &mut bool,
    history: bool,
    association: bool,
) -> Result<Found> {
    let ctx = &discovery(ctx);
    let mut unreadable = false;
    let found = search_evidence(
        ctx,
        paths,
        exclusions,
        excluded_context,
        history,
        association,
        &mut unreadable,
    );
    // Said even when another overlay matched: the unreadable one may be the one that was meant.
    if unreadable && !ctx.privileged_inspection {
        crate::ui::warn(
            "some protected targets could not be read while inferring the overlay; rerun with `--sudo` or name the overlay",
        );
    }
    let found = found?;
    let tie = match found {
        Found::Tie(tie) if !paths.is_empty() => tie,
        other => return Ok(other),
    };
    let current =
        match search_evidence(ctx, &[], None, &mut false, history, association, &mut false) {
            Ok(Found::Obvious(current)) if tie.candidates.contains(&current.overlay.name) => {
                current
            }
            Ok(_) => return Ok(Found::Tie(tie)),
            Err(error) => {
                // Only a tie-breaker: an unusable working directory must not replace the choice.
                tracing::debug!(%error, "working directory cannot break the overlay tie");
                return Ok(Found::Tie(tie));
            }
        };
    let overlay = current.overlay;
    let own_ctx = ctx.with_overlay(overlay.clone()).resolve_data()?;
    let routing = overlay.resolve_mappings(&own_ctx)?;
    let mut resolved = Vec::new();
    for path in paths {
        let path = ctx.absolute_path(path)?;
        match routing.reverse(&path)? {
            ReverseResolution::Unique(found) => resolved.push((path, found)),
            // Choosing an identity cannot disambiguate two source paths within it.
            ReverseResolution::Ambiguous(_) => {
                routing.logical_path_for(&path)?;
            }
            ReverseResolution::Absent => {}
        }
    }
    Ok(Found::Obvious(Box::new(InferredOverlay {
        overlay,
        paths: resolved,
    })))
}

fn search_evidence(
    ctx: &Context,
    paths: &[PathBuf],
    mut exclusions: Option<&mut Exclusions>,
    excluded_context: &mut bool,
    history: bool,
    association: bool,
    unreadable: &mut bool,
) -> Result<Found> {
    let from_context = paths.is_empty();
    let paths = if paths.is_empty() {
        vec![ctx.absolute_path(Path::new("."))?]
    } else {
        paths
            .iter()
            .map(|path| ctx.absolute_path(path))
            .collect::<Result<_>>()?
    };
    let mut skipped = Vec::new();
    let mut candidates = None;
    let mut locations = None;
    let mut selected = BTreeMap::new();
    let mut resolved_paths = Vec::new();
    let mut constraints = Vec::new();
    let mut ambiguity = None;
    let mut overlaps_reported = false;
    for path in &paths {
        if association && let Some(name) = git_association(path)? {
            if let Some(policy) = exclusions.as_deref_mut()
                && policy.excludes(&ctx.repository.canonical_name(&name)?)
            {
                *excluded_context = true;
                return Ok(Found::Nothing);
            }
            let overlay = ctx.repository.get(&name).with_context(|| {
                format!("over.overlay references unavailable overlay {}; specify an overlay explicitly or fix the repository config", crate::ui::style::overlay(&name).for_stderr())
            })?;
            selected.insert(overlay.name.clone(), overlay);
            continue;
        }
        if locations.is_none() {
            locations = Some(ctx.repository.overlay_dirs(true)?);
        }
        let directories = locations.as_ref().expect("locations initialized above");
        let sources = directories
            .iter()
            .map(|directory| Ok((directory, paths_inside_source(path, directory)?)))
            .collect::<Result<Vec<_>>>()?
            .into_iter()
            .filter_map(|(directory, owns)| owns.then_some(directory))
            .collect::<Vec<_>>();
        if sources.len() > 1 {
            ambiguity = Some(format!(
                "ambiguous source overlay for {}; specify NAME or --overlay NAME explicitly",
                crate::ui::style::path(path.display()).for_stderr()
            ));
            constraints.push(
                sources
                    .iter()
                    .map(|directory| {
                        ctx.repository.canonical_name(
                            &directory
                                .strip_prefix(&ctx.repository.root)?
                                .to_string_lossy(),
                        )
                    })
                    .collect::<Result<BTreeSet<_>>>()?,
            );
            continue;
        }
        if let Some(directory) = sources.first() {
            // Source context is authoritative: resolving unrelated targets here defeats lazy loading.
            let name = directory
                .strip_prefix(&ctx.repository.root)?
                .to_string_lossy();
            if let Some(policy) = exclusions.as_deref_mut()
                && policy.excludes(&ctx.repository.canonical_name(&name)?)
            {
                // Authoritative excluded context must never activate host fallback.
                *excluded_context = true;
                return Ok(Found::Nothing);
            }
            let overlay = (|| -> Result<_> {
                let overlay = ctx.repository.get(&name)?;
                let own_ctx = ctx.with_overlay(overlay.clone()).resolve_data()?;
                if let Some(policy) = exclusions.as_deref_mut() {
                    policy.validate(&own_ctx, std::slice::from_ref(&overlay))?;
                }
                if history {
                    ResolvedMappings::for_history(&overlay, &own_ctx)?;
                } else {
                    overlay.resolve_mappings(&own_ctx)?;
                }
                Ok(overlay)
            })()
            .with_context(|| {
                format!(
                    "cannot resolve overlay {} owning {}",
                    crate::ui::style::overlay(&name).for_stderr(),
                    crate::ui::style::path(path.display()).for_stderr()
                )
            })?;
            selected.insert(overlay.name.clone(), overlay);
            continue;
        }
        // The source repository is never part of a target: without this, every overlay
        // targeting one of its ancestors (such as `~`) ties and hides the host fallback.
        if paths_inside_source(path, &ctx.repository.root)? {
            if !overlaps_reported {
                warn_overlapping_targets(ctx, directories, exclusions.as_deref_mut(), history)?;
                overlaps_reported = true;
            }
            continue;
        }
        if candidates.is_none() {
            let mut prepared = Vec::new();
            for directory in directories {
                let name = ctx.repository.canonical_name(
                    &directory
                        .strip_prefix(&ctx.repository.root)?
                        .to_string_lossy(),
                )?;
                if let Some(policy) = exclusions.as_deref_mut()
                    && policy.excludes(&name)
                {
                    // Metadata routing can identify an excluded target without rendering its content.
                    let routing = (|| -> Result<_> {
                        let overlay = ctx.repository.get(&name)?;
                        let own_ctx = ctx.with_overlay(overlay.clone()).resolve_data()?;
                        overlay.resolve_mappings(&own_ctx)
                    })();
                    match routing {
                        Ok(routing) => {
                            for path in &paths {
                                if !matches!(routing.reverse(path)?, ReverseResolution::Absent) {
                                    *excluded_context = true;
                                }
                            }
                        }
                        Err(error) => {
                            tracing::debug!(overlay = %name, %error, "skipping unresolved excluded selection candidate");
                        }
                    }
                    continue;
                }
                let candidate = (|| -> Result<_> {
                    let overlay = ctx.repository.get(
                        &directory
                            .strip_prefix(&ctx.repository.root)?
                            .to_string_lossy(),
                    )?;
                    let ctx = ctx.with_overlay(overlay.clone()).resolve_data()?;
                    // Keep conflicts attached to routing evidence rather than hiding a winning candidate.
                    let validation = match exclusions.as_deref_mut() {
                        Some(policy) => policy.validate(&ctx, std::slice::from_ref(&overlay)),
                        None => Ok(()),
                    };
                    Ok(Candidate {
                        overlay: overlay.clone(),
                        routing: if history {
                            ResolvedMappings::for_history(&overlay, &ctx)?
                        } else {
                            overlay.resolve_mappings(&ctx)?
                        },
                        deployment_blocked: validation.is_err(),
                        // A broken sidecar must not erase an already-identifiable target.
                        tree: validation.and_then(|()| {
                            if history {
                                DesiredTree::build_own_history(&ctx, &overlay)
                            } else {
                                DesiredTree::build_own(&ctx, &overlay)
                            }
                        }),
                    })
                })();
                match candidate {
                    Ok(candidate) => prepared.push(candidate),
                    Err(error) => {
                        // An unrelated machine-specific target must not block local inference.
                        for path in &paths {
                            if paths_inside_source(path, directory)? {
                                return Err(error).with_context(|| {
                                    format!(
                                        "cannot resolve overlay {} owning {}",
                                        crate::ui::style::overlay(
                                            directory
                                                .strip_prefix(&ctx.repository.root)
                                                .unwrap_or(directory)
                                                .display()
                                        )
                                        .for_stderr(),
                                        crate::ui::style::path(path.display()).for_stderr()
                                    )
                                });
                            }
                        }
                        *unreadable |= permission_denied(&error);
                        tracing::debug!(overlay = %directory.display(), %error, "skipping unresolved selection candidate");
                        // Remembered so the picker can say what it is not offering.
                        skipped.push(name.clone());
                    }
                }
            }
            candidates = Some(prepared);
        }
        // Every candidate entry asks again for the physical location of the same directories;
        // remembering the answers while this read-only loop runs avoids repeating each path
        // walk. It is scoped to the loop because tree building does not benefit and a write
        // later in the command must never see a remembered answer.
        let _memo = crate::memo::enter();
        let mut tiers = BTreeMap::<Evidence, BTreeMap<String, &Candidate>>::new();
        for candidate in candidates.as_ref().expect("candidates prepared above") {
            let mut owns = paths_inside_source(path, &candidate.overlay.root)?;
            let mut sibling = false;
            if let Err(error) = &candidate.tree {
                *unreadable |= permission_denied(error);
            }
            for entry in candidate
                .tree
                .as_ref()
                .map(|tree| tree.entries())
                .unwrap_or_default()
            {
                // Broken deployment ancestors cannot provide alias evidence for unrelated paths.
                match owns_path(entry, path).and_then(|owned| {
                    owns |= owned;
                    is_sibling(entry, path)
                }) {
                    Ok(found) => sibling |= found,
                    Err(error) => {
                        tracing::debug!(overlay = %candidate.overlay.name, target = %entry.target.display(), %error, "skipping unresolved destination alias")
                    }
                }
            }
            let tier = if owns {
                Some(Evidence::Ownership)
            } else if sibling {
                Some(Evidence::Sibling)
            } else if !matches!(candidate.routing.reverse(path)?, ReverseResolution::Absent) {
                Some(Evidence::Target)
            } else {
                None
            };
            if let Some(tier) = tier {
                if candidate.deployment_blocked {
                    // Missing tree evidence must not let another root win and execute unexpectedly.
                    // An explicit name avoids preparing this blocked candidate's content.
                    if let Err(error) = &candidate.tree {
                        bail!(
                            "cannot safely infer an overlay for {}: candidate {} has a deployment conflict: {error:#}; specify NAME explicitly to disambiguate",
                            crate::ui::style::path(path.display()).for_stderr(),
                            crate::ui::style::overlay(&candidate.overlay.name).for_stderr()
                        );
                    }
                }
                tiers
                    .entry(tier)
                    .or_default()
                    .insert(candidate.overlay.name.clone(), candidate);
            }
        }
        if let Some(tier) = tiers.into_values().next() {
            constraints.push(tier.keys().cloned().collect());
            if tier.len() > 1 {
                ambiguity = Some(format!(
                    "ambiguous overlay for {}: {}; specify NAME or --overlay NAME explicitly",
                    crate::ui::style::path(path.display()).for_stderr(),
                    tier.keys()
                        .map(|name| crate::ui::style::overlay(name).for_stderr().to_string())
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
                // Inspect later operands before offering a choice, so ambiguity cannot hide conflicting ownership.
                continue;
            }
            for (name, candidate) in tier {
                match candidate.routing.reverse(path)? {
                    ReverseResolution::Unique(found) => resolved_paths.push((path.clone(), found)),
                    ReverseResolution::Ambiguous(_) => {
                        // Naming the overlay cannot disambiguate two source paths within it.
                        if let Err(error) = candidate.routing.logical_path_for(path) {
                            return Err(AmbiguousSelection(error.to_string()).into());
                        }
                    }
                    ReverseResolution::Absent => {}
                }
                if let Err(error) = &candidate.tree {
                    return Err(anyhow!(
                        "cannot resolve overlay {} for {}: {error:#}",
                        crate::ui::style::overlay(&name).for_stderr(),
                        crate::ui::style::path(path.display()).for_stderr()
                    ));
                }
                selected.insert(name, candidate.overlay.clone());
            }
        }
    }
    ensure!(
        selected.len() <= 1,
        AmbiguousSelection(format!(
            "ambiguous overlay across selected paths: {}; specify NAME or --overlay NAME explicitly",
            selected.keys().cloned().collect::<Vec<_>>().join(", ")
        ))
    );
    if let Some(message) = ambiguity {
        constraints.extend(selected.keys().map(|name| BTreeSet::from([name.clone()])));
        let candidates = compatible_candidates(&constraints);
        ensure!(
            !candidates.is_empty(),
            AmbiguousSelection(
                "paths belong to different overlays; specify NAME or --overlay NAME explicitly"
                    .into()
            )
        );
        return Ok(Found::Tie(SelectionRequired {
            candidates: candidates.into_iter().collect(),
            absolute_paths: false,
            from_context,
            skipped,
            message,
        }));
    }
    Ok(match selected.into_values().next() {
        Some(overlay) => Found::Obvious(Box::new(InferredOverlay {
            overlay,
            paths: resolved_paths,
        })),
        None => Found::Nothing,
    })
}

/// Say which overlays target the source repository, so ignoring them is never silent.
fn warn_overlapping_targets(
    ctx: &Context,
    directories: &[PathBuf],
    mut exclusions: Option<&mut Exclusions>,
    history: bool,
) -> Result<()> {
    // Read-only, and every overlay resolves the same ancestors.
    let _memo = crate::memo::enter();
    for directory in directories {
        let name = ctx.repository.canonical_name(
            &directory
                .strip_prefix(&ctx.repository.root)?
                .to_string_lossy(),
        )?;
        if let Some(policy) = exclusions.as_deref_mut()
            && policy.excludes(&name)
        {
            continue;
        }
        let target = (|| -> Result<_> {
            let overlay = ctx.repository.get(&name)?;
            let own_ctx = ctx.with_overlay(overlay.clone()).resolve_data()?;
            let routing = if history {
                ResolvedMappings::for_history(&overlay, &own_ctx)?
            } else {
                overlay.resolve_mappings(&own_ctx)?
            };
            routing.target_within(&ctx.repository.root)
        })();
        match target {
            Ok(Some(target)) => crate::ui::warn(format!(
                "ignoring overlay {}: its target {} is inside the source repository",
                crate::ui::style::overlay(&name).for_stderr(),
                crate::ui::style::path(target.display()).for_stderr()
            )),
            Ok(None) => {}
            // A broken or machine-specific overlay must not block selection from here.
            Err(error) => {
                tracing::debug!(overlay = %name, %error, "cannot check the target of an overlay")
            }
        }
    }
    Ok(())
}

pub fn infer(ctx: &Context, paths: &[PathBuf]) -> Result<Option<Overlay>> {
    Ok(infer_selection(ctx, paths)?.map(|selection| selection.overlay))
}

fn permission_denied(error: &anyhow::Error) -> bool {
    error.chain().any(|cause| {
        cause
            .downcast_ref::<std::io::Error>()
            .is_some_and(|error| error.kind() == std::io::ErrorKind::PermissionDenied)
    })
}

fn paths_inside_source(path: &Path, source: &Path) -> Result<bool> {
    Ok(
        path.starts_with(source)
            || mapping::location(path)?.starts_with(mapping::physical(source)?),
    )
}

fn is_sibling(entry: &DesiredEntry, path: &Path) -> Result<bool> {
    if matches!(entry.intent, MaterializationIntent::Directory) {
        return Ok(false);
    }
    let directory = if path.is_dir() {
        path
    } else {
        path.parent().unwrap_or(path)
    };
    // A shared checkout is one entry for many files, so its neighbors are its projected files.
    if has_projected_neighbor(entry, path, directory)? {
        return Ok(true);
    }
    // Check the deployment namespace before resolving possibly-broken directory links.
    Ok(
        (entry.target.parent() == Some(directory) && entry.target != path)
            || (mapping::location(&entry.target)?.parent()
                == Some(mapping::physical(directory)?.as_path())
                && mapping::location(&entry.target)? != mapping::location(path)?),
    )
}

fn has_projected_neighbor(entry: &DesiredEntry, path: &Path, directory: &Path) -> Result<bool> {
    let MaterializationIntent::ScopedVirtualCheckout(scope) = &entry.intent else {
        return Ok(false);
    };
    // Without a projection the checkout owns every file, which ownership already covers.
    let Some(projection) = &scope.projection else {
        return Ok(false);
    };
    let relative = match directory.strip_prefix(&entry.target) {
        Ok(relative) => relative.to_path_buf(),
        Err(_) => {
            match mapping::physical(directory)?.strip_prefix(mapping::physical(&entry.target)?) {
                Ok(relative) => relative.to_path_buf(),
                Err(_) => return Ok(false),
            }
        }
    };
    Ok(projection
        .range(relative.clone()..)
        .take_while(|leaf| leaf.starts_with(&relative))
        .any(|leaf| {
            leaf.parent() == Some(relative.as_path())
                && entry.target.join(leaf) != path
                && scope.owns_target(leaf)
        }))
}

fn owns_path(entry: &DesiredEntry, path: &Path) -> Result<bool> {
    if matches!(entry.intent, MaterializationIntent::Directory) {
        // Every overlay scaffolds its target; treating that as ownership defeats sibling inference.
        return Ok(false);
    }
    // Try the deployment namespace before resolving parents inside directory symlinks.
    let owns = |path: &Path, target: &Path| match &entry.intent {
        MaterializationIntent::SymlinkDirectory { .. } | MaterializationIntent::Checkout => {
            path.starts_with(target)
        }
        intent if intent.is_virtual_checkout() => path.strip_prefix(target).is_ok_and(|relative| {
            intent
                .checkout_scope()
                .owns_target_kind(relative, path.is_dir())
        }),
        _ => path == target,
    };
    Ok(owns(path, &entry.target)
        || owns(
            &mapping::location(path)?,
            &mapping::location(&entry.target)?,
        ))
}

fn git_association(path: &Path) -> Result<Option<String>> {
    let mut directory = path;
    while !directory.is_dir() {
        let Some(parent) = directory.parent() else {
            return Ok(None);
        };
        directory = parent;
    }
    match git2::Repository::discover(directory) {
        Ok(repo) => association::read(&repo),
        Err(error) if error.code() == git2::ErrorCode::NotFound => Ok(None),
        Err(error) => Err(error).context("failed to inspect contextual Git repository"),
    }
}

/// Keep operand interpretation paired with the evidence that selected the overlay.
#[derive(Clone)]
pub(crate) struct CommitSelection {
    pub overlay: Overlay,
    pub paths: Vec<PathBuf>,
    /// The overlay was named, so every owned change is recorded rather than only `paths`.
    pub whole: bool,
}

/// Commit already-associated checkouts without discovering every overlay's contents.
///
/// Each name selects its overlay as a whole; each path selects the overlay that records it.
/// One selection comes back per overlay, so a single invocation can record changes in several
/// overlays.
pub(crate) fn select_commit(
    ctx: &Context,
    names: &[String],
    paths: &[PathBuf],
) -> Result<Vec<CommitSelection>> {
    let contextual = |overlay| {
        vec![CommitSelection {
            overlay,
            paths: Vec::new(),
            whole: false,
        }]
    };
    // Overlays in name order, so output is stable.
    let mut groups: std::collections::BTreeMap<String, (bool, Vec<PathBuf>)> =
        std::collections::BTreeMap::new();
    for name in names {
        // Resolving the name now rejects an overlay that does not exist before anything else runs.
        let overlay = ctx.repository.get(name)?;
        groups.entry(overlay.name).or_default().0 = true;
    }
    if paths.is_empty() && !groups.is_empty() {
        return finish_commit_groups(ctx, groups);
    }
    // macOS /var aliases and symlinked collections must share cwd's physical namespace.
    let cwd = mapping::physical(&ctx.absolute_path(Path::new("."))?)?;
    let collection = mapping::physical(&ctx.repository.root)?;
    // Operand ownership outranks an unrelated cwd association; no-path selection stays lazy.
    if paths.is_empty()
        && let Some(name) = git_association(&cwd)?
    {
        return ctx.repository.get(&name).map(contextual);
    }
    if !paths.is_empty() {
        let state =
            crate::materialize::virtual_checkout::state::state_file()?.inspect_blocking()?;
        for operand in paths {
            let path = mapping::location(&ctx.absolute_path(operand)?)?;
            let mut sources = std::collections::BTreeSet::new();
            let mut targets = std::collections::BTreeSet::new();
            for (key, record) in &state.checkouts {
                let source = record
                    .source_repository
                    .as_ref()
                    .map(|root| mapping::physical(&root.join(&record.managed_path)))
                    .transpose()?;
                if source
                    .as_ref()
                    .is_some_and(|source| !source.starts_with(&collection))
                {
                    continue;
                }
                if source.as_ref().is_some_and(|source| {
                    path.strip_prefix(source)
                        .is_ok_and(|relative| record.scope.owns_source_kind(relative, true))
                }) {
                    sources.insert(record.overlay.clone());
                }
                let target = mapping::location(
                    &crate::materialize::virtual_checkout::state::target_for_key(key)?,
                )?;
                // Prefix ownership also handles directories removed since application.
                if path
                    .strip_prefix(&target)
                    .is_ok_and(|relative| record.scope.owns_target_kind(relative, true))
                {
                    targets.insert(record.overlay.clone());
                }
            }
            let owners = if sources.is_empty() { targets } else { sources };
            // Re-anchoring after inference could silently commit a colliding source-relative file.
            let absolute = ctx.absolute_path(operand)?;
            match owners.len() {
                0 => {
                    return Err(anyhow!(
                        "{} is not owned by any overlay's virtual checkout; acquire it with \
                         `over add` first",
                        crate::ui::style::path(absolute.display()).for_stderr()
                    ));
                }
                1 => {
                    let owner = owners.into_iter().next().unwrap_or_default();
                    groups.entry(owner).or_default().1.push(absolute);
                }
                _ => {
                    // A named owner already records every change below this path.
                    if owners
                        .iter()
                        .any(|owner| groups.get(owner).is_some_and(|g| g.0))
                    {
                        continue;
                    }
                    // Picking one owner could leave another owner's files out of the commit.
                    return Err(anyhow!(
                        "{} is owned by several overlays ({}); name the overlay to commit",
                        crate::ui::style::path(absolute.display()).for_stderr(),
                        owners.into_iter().collect::<Vec<_>>().join(", ")
                    ));
                }
            }
        }
        return finish_commit_groups(ctx, groups);
    }
    let state = crate::materialize::virtual_checkout::state::state_file()?.inspect_blocking()?;
    let mut sources = std::collections::BTreeSet::new();
    let mut targets = std::collections::BTreeSet::new();
    for (target, record) in &state.checkouts {
        let target = crate::materialize::virtual_checkout::state::target_for_key(target)?;
        let source = record
            .source_repository
            .as_ref()
            .map(|root| mapping::physical(&root.join(&record.managed_path)))
            .transpose()?;
        // A record from another collection is not evidence for a same-named overlay here.
        if source
            .as_ref()
            .is_some_and(|source| !source.starts_with(&collection))
        {
            continue;
        }
        let target_owned = cwd
            .strip_prefix(&target)
            .is_ok_and(|relative| record.scope.owns_target_kind(relative, true));
        if target_owned {
            targets.insert(record.overlay.clone());
        }
        if source.as_ref().is_some_and(|source| {
            cwd.strip_prefix(source)
                .is_ok_and(|relative| record.scope.owns_source_kind(relative, true))
        }) {
            sources.insert(record.overlay.clone());
        }
    }
    // Source context remains authoritative even when another overlay targets that directory.
    let names = if sources.is_empty() { targets } else { sources };
    if names.len() > 1 {
        return Err(SelectionRequired {
            candidates: names.into_iter().collect(),
            absolute_paths: false,
            from_context: false,
            skipped: Vec::new(),
            message: "ambiguous overlay; name the overlay to commit".into(),
        }
        .into_error());
    }
    if let Some(name) = names.into_iter().next() {
        return ctx.repository.get(&name).map(contextual);
    }
    // Descriptor probing is bounded by cwd depth, not by repository size.
    for directory in cwd
        .ancestors()
        .take_while(|directory| directory.starts_with(&collection))
    {
        if directory != collection
            && crate::overlays::EXTENSIONS
                .iter()
                .any(|ext| directory.join(format!("over.{ext}")).is_file())
        {
            return ctx
                .repository
                .get(&directory.strip_prefix(&collection)?.to_string_lossy())
                .map(contextual);
        }
    }
    Err(missing(
        "cannot infer an overlay; name the overlay or run from an active overlay context",
    ))
}

/// Turn the grouped operands into one selection per overlay.
fn finish_commit_groups(
    ctx: &Context,
    groups: std::collections::BTreeMap<String, (bool, Vec<PathBuf>)>,
) -> Result<Vec<CommitSelection>> {
    groups
        .into_iter()
        .map(|(name, (whole, paths))| {
            Ok(CommitSelection {
                overlay: ctx.repository.get(&name)?,
                paths,
                whole,
            })
        })
        .collect()
}

/// Select explicitly, then by the obvious overlay, then as far as `host` allows.
pub fn select(
    ctx: &Context,
    name: Option<&str>,
    paths: &[PathBuf],
    host: HostFallback,
) -> Result<Overlay> {
    if let Some(name) = name {
        return ctx.repository.get(name);
    }
    if let Some(overlay) = infer_with_host_for(ctx, paths, host)? {
        return Ok(overlay);
    }
    Err(missing(format!(
        "cannot infer an overlay; provide NAME or --overlay NAME explicitly{}",
        if matches!(host, HostFallback::Never) {
            ""
        } else {
            " or configure host_overlay"
        }
    )))
}

/// Prefer a unique reporting context, using the host for absent or ambiguous overlay identity.
pub fn infer_or_host(ctx: &Context) -> Result<Option<Overlay>> {
    infer_with_host(ctx, HostFallback::WhenAbsentOrAmbiguous)
}

/// When the configured host overlay may stand in for an overlay that inference did not settle.
#[derive(Clone, Copy)]
pub enum HostFallback {
    Never,
    /// Commands that change files may only use the host when nothing matched: a guess between
    /// several matching overlays could apply or synchronize the wrong one.
    WhenAbsent,
    /// Reporting commands may also let the host choose between matching overlays.
    WhenAbsentOrAmbiguous,
}

/// The one rule for "no overlay named": infer from the invocation directory and let the
/// configured host overlay settle what inference did not, as far as `host` allows. Callers
/// differ only in that policy (and in their own opt-in), so the rule cannot drift between
/// commands, as it did when each wrote its own copy.
pub(crate) fn infer_with_host(ctx: &Context, host: HostFallback) -> Result<Option<Overlay>> {
    infer_with_host_for(ctx, &[], host)
}

fn infer_with_host_for(
    ctx: &Context,
    paths: &[PathBuf],
    host: HostFallback,
) -> Result<Option<Overlay>> {
    match find_overlay(ctx, paths, None, &mut false, false, true)? {
        Found::Obvious(found) => Ok(Some(found.overlay)),
        Found::Nothing if !matches!(host, HostFallback::Never) => ctx.repository.host_overlay(ctx),
        Found::Nothing => Ok(None),
        Found::Tie(tie) => {
            // A host can choose an overlay identity, but cannot repair ambiguous source mappings.
            if matches!(host, HostFallback::WhenAbsentOrAmbiguous)
                && let Some(overlay) = ctx.repository.host_overlay(ctx)?
            {
                return Ok(Some(overlay));
            }
            // Without a host the ambiguity stands, so the picker can still ask.
            Err(tie.into_error())
        }
    }
}

/// Select a mutation target without turning machine identity into deployment intent.
pub fn select_context(ctx: &Context, name: Option<&str>, paths: &[PathBuf]) -> Result<Overlay> {
    select(ctx, name, paths, HostFallback::Never)
}

fn apply_host_policy(ctx: &Context) -> Result<HostFallback> {
    Ok(if ctx.repository.apply_config()?.default_to_host {
        HostFallback::WhenAbsent
    } else {
        HostFallback::Never
    })
}

/// Apply has its own opt-in for using the host without explicit or active selection.
pub fn select_apply(ctx: &Context, name: Option<&str>) -> Result<Overlay> {
    if let Some(name) = name {
        return ctx.repository.get(name);
    }
    if let Some(overlay) = infer_with_host(ctx, apply_host_policy(ctx)?)? {
        return Ok(overlay);
    }
    Err(missing(
        "cannot infer an overlay; run `over apply NAME`, use an active overlay context, or configure host_overlay and apply.default_to_host = true",
    ))
}

/// Select apply roots without treating an excluded authoritative context as absence.
pub(crate) fn select_apply_with_exclusions(
    ctx: &Context,
    exclusions: &mut Exclusions,
) -> Result<Option<Overlay>> {
    let mut excluded_context = false;
    if let Some(selection) = find_overlay(
        ctx,
        &[],
        Some(exclusions),
        &mut excluded_context,
        false,
        true,
    )?
    .settled()?
    {
        return Ok(Some(selection.overlay));
    }
    if excluded_context {
        return Ok(None);
    }
    if ctx.repository.apply_config()?.default_to_host
        && let Some(overlay) = ctx.repository.host_overlay(ctx)?
    {
        return Ok((!exclusions.excludes(&overlay.name)).then_some(overlay));
    }
    Err(missing(
        "cannot infer an overlay; run `over apply NAME`, use an active overlay context, or configure host_overlay and apply.default_to_host = true",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use assert_fs::prelude::*;

    /// Infer the overlay deploying `target`, with a second overlay needing `sudo`. The closed
    /// session fails any privileged request without starting `sudo`.
    #[cfg(unix)]
    fn infer_beside_a_sudo_overlay(target: &str, sudo_flag: bool) -> Option<String> {
        let temp = assert_fs::TempDir::new().unwrap();
        temp.child("repo/plain/over.toml")
            .write_str(&format!(
                "target = '{}'",
                temp.path().join("home").display()
            ))
            .unwrap();
        temp.child("repo/plain/plain.conf").write_str("").unwrap();
        // Redirecting with `sudo` is what makes examining an overlay read a protected target.
        temp.child("repo/system/over.toml")
            .write_str(&format!(
                "[[rules]]\npath = 'etc'\ntarget = '{}'\nsudo = true",
                temp.path().join("etc").display()
            ))
            .unwrap();
        temp.child("repo/system/etc/system.conf")
            .write_str("")
            .unwrap();
        temp.child("home").create_dir_all().unwrap();
        temp.child("etc").create_dir_all().unwrap();
        let session = std::sync::Arc::new(crate::target_fs::Session::default());
        session.shutdown().unwrap();
        // A writable context, as `over sync` has: inference itself has to stay read-only.
        let ctx = Context::builder()
            .repository(crate::overlays::Repository::new(temp.path().join("repo")))
            .root(temp.path().join("home"))
            .target_fs(session)
            .privileged_inspection(sudo_flag)
            .build();
        infer(&ctx, &[temp.path().join(target)])
            .unwrap()
            .map(|overlay| overlay.name)
    }

    #[cfg(unix)]
    #[rstest::rstest]
    #[case::beside_it("home/plain.conf", "plain")]
    #[case::inside_it("etc/system.conf", "system")]
    fn inferring_an_overlay_never_uses_sudo_on_its_own(
        #[case] target: &str,
        #[case] expected: &str,
    ) {
        assert_eq!(
            infer_beside_a_sudo_overlay(target, false).as_deref(),
            Some(expected)
        );
    }

    #[cfg(unix)]
    #[test]
    fn an_explicit_sudo_reaches_the_targets_examined_while_inferring() {
        // The unavailable helper drops the overlay which needs it, proving it was asked.
        assert_eq!(infer_beside_a_sudo_overlay("etc/system.conf", true), None);
    }

    #[test]
    fn ambiguity_only_offers_candidates_from_the_strongest_evidence_tier() {
        let temp = assert_fs::TempDir::new().unwrap();
        for name in ["one", "two", "weaker"] {
            temp.child(format!("repo/{name}/over.toml"))
                .write_str("target = '~'")
                .unwrap();
        }
        for name in ["one", "two"] {
            temp.child(format!("repo/{name}/file"))
                .write_str(name)
                .unwrap();
        }
        let ctx = Context::builder()
            .repository(crate::overlays::Repository::new(temp.path().join("repo")))
            .root(temp.path().join("home"))
            .build();
        let error = infer(&ctx, &[temp.path().join("home/file")]).unwrap_err();
        assert_eq!(
            error
                .downcast_ref::<SelectionRequired>()
                .unwrap()
                .candidates,
            ["one", "two"]
        );
        assert!(error.is::<AmbiguousSelection>());
    }

    /// Two overlays deploy into the same home, so inferring from the home directory is ambiguous.
    fn ambiguous_home(host_config: &str) -> (assert_fs::TempDir, std::sync::Arc<Context>) {
        let temp = assert_fs::TempDir::new().unwrap();
        temp.child("repo/over.toml").write_str(host_config).unwrap();
        for name in ["one", "two"] {
            temp.child(format!("repo/{name}/over.toml"))
                .write_str("target = '~'")
                .unwrap();
            temp.child(format!("repo/{name}/file"))
                .write_str(name)
                .unwrap();
        }
        temp.child("home").create_dir_all().unwrap();
        // Inference from `.` reads the process directory, so it must be the home directory;
        // callers run in an isolated process so that no other test sees the change.
        std::env::set_current_dir(temp.path().join("home")).unwrap();
        let ctx = Context::builder()
            .repository(crate::overlays::Repository::new(temp.path().join("repo")))
            .root(temp.path().join("home"))
            .build();
        (temp, ctx)
    }

    #[test]
    fn an_ambiguous_working_directory_is_settled_by_the_host_when_allowed() {
        if crate::cli::common::run_in_isolated_process() {
            return;
        }
        let (_temp, ctx) = ambiguous_home("host_overlay = 'two'");
        let overlay = infer_with_host(&ctx, HostFallback::WhenAbsentOrAmbiguous)
            .unwrap()
            .unwrap();
        assert_eq!(overlay.name, "two");
    }

    #[test]
    fn an_ambiguous_working_directory_still_asks_when_the_host_may_only_fill_in_absence() {
        if crate::cli::common::run_in_isolated_process() {
            return;
        }
        let (_temp, ctx) = ambiguous_home("host_overlay = 'two'");
        let error = infer_with_host(&ctx, HostFallback::WhenAbsent).unwrap_err();
        let required = error.downcast_ref::<SelectionRequired>().unwrap();
        assert!(required.from_context);
        assert_eq!(required.candidates, ["one", "two"]);
    }

    #[test]
    fn apply_from_an_ambiguous_working_directory_ignores_the_host_even_with_default_to_host() {
        if crate::cli::common::run_in_isolated_process() {
            return;
        }
        let (_temp, ctx) = ambiguous_home("host_overlay = 'two'\napply.default_to_host = true");
        assert!(
            select_apply(&ctx, None)
                .unwrap_err()
                .is::<AmbiguousSelection>()
        );
    }

    #[test]
    fn apply_from_an_ambiguous_working_directory_still_asks_when_default_to_host_is_unset() {
        if crate::cli::common::run_in_isolated_process() {
            return;
        }
        let (_temp, ctx) = ambiguous_home("host_overlay = 'two'");
        let error = select_apply(&ctx, None).unwrap_err();
        assert!(error.is::<AmbiguousSelection>());
    }

    #[test]
    fn an_ambiguous_working_directory_without_a_host_keeps_its_ambiguity() {
        if crate::cli::common::run_in_isolated_process() {
            return;
        }
        let (_temp, ctx) = ambiguous_home("");
        let error = infer_with_host(&ctx, HostFallback::WhenAbsentOrAmbiguous).unwrap_err();
        assert!(error.is::<AmbiguousSelection>());
    }

    #[test]
    fn an_ambiguity_between_path_operands_is_not_marked_as_from_the_context() {
        let (temp, ctx) = ambiguous_home("");
        let error = infer(&ctx, &[temp.path().join("home/file")]).unwrap_err();
        assert!(
            !error
                .downcast_ref::<SelectionRequired>()
                .unwrap()
                .from_context
        );
    }

    #[test]
    fn an_overlay_that_cannot_be_resolved_is_reported_as_skipped() {
        if crate::cli::common::run_in_isolated_process() {
            return;
        }
        let (temp, ctx) = ambiguous_home("");
        // A data dependency on an overlay that does not exist makes resolution fail.
        temp.child("repo/broken/over.toml")
            .write_str("target = '~'\nuses = ['missing']")
            .unwrap();
        temp.child("repo/broken/file").write_str("broken").unwrap();
        let error = infer_with_host(&ctx, HostFallback::WhenAbsent).unwrap_err();
        let required = error.downcast_ref::<SelectionRequired>().unwrap();
        assert_eq!(required.skipped, ["broken"]);
        assert_eq!(required.candidates, ["one", "two"]);
    }

    #[test]
    fn inference_leaves_no_remembered_path_answers_behind() {
        let temp = assert_fs::TempDir::new().unwrap();
        for name in ["one", "two"] {
            temp.child(format!("repo/{name}/over.toml"))
                .write_str("target = '~'")
                .unwrap();
            temp.child(format!("repo/{name}/file"))
                .write_str(name)
                .unwrap();
        }
        let ctx = Context::builder()
            .repository(crate::overlays::Repository::new(temp.path().join("repo")))
            .root(temp.path().join("home"))
            .build();
        // Ambiguity is the error path; it must close the scope as well as success does.
        assert!(infer(&ctx, &[temp.path().join("home/file")]).is_err());
        // A write after selection must never read an answer remembered during it, so no
        // memo scope may still be open once inference returns.
        let probe = temp.path().join("probe");
        crate::memo::remember("inference-scope-probe", &probe, 1_u8);
        assert!(crate::memo::recall::<u8>("inference-scope-probe", &probe).is_none());
    }

    #[test]
    fn an_early_ambiguity_cannot_hide_later_conflicting_operand_ownership() {
        let temp = assert_fs::TempDir::new().unwrap();
        for name in ["one", "two", "three"] {
            temp.child(format!("repo/{name}/over.toml"))
                .write_str("target = '~'")
                .unwrap();
        }
        for name in ["one", "two"] {
            temp.child(format!("repo/{name}/ambiguous"))
                .write_str(name)
                .unwrap();
        }
        temp.child("repo/three/owned").write_str("three").unwrap();
        let ctx = Context::builder()
            .repository(crate::overlays::Repository::new(temp.path().join("repo")))
            .root(temp.path().join("home"))
            .build();
        let error = infer(
            &ctx,
            &[
                temp.path().join("home/ambiguous"),
                temp.path().join("home/owned"),
            ],
        )
        .unwrap_err();
        assert!(error.to_string().contains("different overlays"));
        assert!(!error.is::<SelectionRequired>());
    }
}
