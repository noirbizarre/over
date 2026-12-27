//! Desired-versus-desired ownership, independent of deployment state or ordering.

use std::fs;
use std::path::{Path, PathBuf};

use crate::desired::{DesiredEntry, DesiredTree, MaterializationIntent, Provenance};

/// Stable identity lets presentation layers deduplicate shared compositions.
#[derive(Debug, PartialEq, Eq, Hash)]
pub(crate) struct OwnershipIssue {
    key: Option<ConflictKey>,
    pub message: String,
}

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct ClaimIdentity {
    overlay: String,
    source: String,
    target: PathBuf,
}

#[derive(Debug, PartialEq, Eq, Hash)]
pub(crate) struct ConflictKey {
    claims: [ClaimIdentity; 2],
    reason: String,
}

/// Name of the owning overlay, without building the source string `owner` returns.
fn owner_name(entry: &DesiredEntry) -> &str {
    match &entry.provenance {
        Provenance::Overlay { overlay, .. }
        | Provenance::SymlinkSidecar { overlay, .. }
        | Provenance::PartialSidecar { overlay, .. }
        | Provenance::Git { overlay, .. } => overlay,
    }
}

/// Whether the entry's checkout projection is compared leaf by leaf, which can
/// conflict with entries whose own targets are unrelated to the checkout root
/// (a symlink inside the checkout can lead anywhere).
fn has_projection(entry: &DesiredEntry) -> bool {
    matches!(
        &entry.intent,
        MaterializationIntent::ScopedVirtualCheckout(scope) if scope.projection.is_some()
    )
}

/// Record every pair of entries whose paths are equal or nested in either
/// direction. Only such pairs can share a namespace, so the quadratic scan over
/// all pairs is limited to them (a few thousand entries made it dominate
/// `over lint` and `over doctor`).
fn add_related_pairs(
    paths: &[Option<&Path>],
    pairs: &mut std::collections::BTreeSet<(usize, usize)>,
) {
    let mut by_path: std::collections::HashMap<&Path, Vec<usize>> =
        std::collections::HashMap::new();
    for (index, path) in paths.iter().enumerate() {
        if let Some(path) = path {
            by_path.entry(path).or_default().push(index);
        }
    }
    for (index, path) in paths.iter().enumerate() {
        let Some(path) = path else { continue };
        // Every ancestor of a path (itself included) is a path it is nested under.
        for ancestor in path.ancestors() {
            for &other in by_path.get(ancestor).into_iter().flatten() {
                if other != index {
                    pairs.insert((index.min(other), index.max(other)));
                }
            }
        }
    }
}

fn owner(entry: &DesiredEntry) -> (&str, String) {
    match &entry.provenance {
        Provenance::Overlay {
            overlay, source, ..
        } => (overlay, source.display().to_string()),
        Provenance::SymlinkSidecar {
            overlay, config, ..
        }
        | Provenance::PartialSidecar { overlay, config } => (overlay, config.display().to_string()),
        Provenance::Git {
            overlay, repo_key, ..
        } => (overlay, format!("git[{repo_key}]")),
    }
}

fn scaffold(entry: &DesiredEntry) -> bool {
    matches!(entry.intent, MaterializationIntent::Directory)
}

fn directory(entry: &DesiredEntry) -> bool {
    matches!(
        entry.intent,
        MaterializationIntent::Directory
            | MaterializationIntent::SymlinkDirectory { .. }
            | MaterializationIntent::Checkout
            | MaterializationIntent::VirtualCheckout
            | MaterializationIntent::ScopedVirtualCheckout(_)
    )
}

fn owns(entry: &DesiredEntry, target: &Path, is_dir: bool) -> bool {
    let Ok(relative) = target.strip_prefix(&entry.target) else {
        return false;
    };
    match &entry.intent {
        MaterializationIntent::ScopedVirtualCheckout(scope) => {
            scope.owns_target_kind(relative, is_dir)
        }
        _ => true,
    }
}

/// Return a concrete shared namespace witness, respecting checkout holes.
fn overlap(a: &DesiredEntry, b: &DesiredEntry) -> anyhow::Result<Option<PathBuf>> {
    let root = if a.target.starts_with(&b.target) {
        &a.target
    } else if b.target.starts_with(&a.target) {
        &b.target
    } else {
        return Ok(None);
    };
    let is_dir = if a.target == *root {
        directory(a)
    } else {
        directory(b)
    };
    if owns(a, root, is_dir) && owns(b, root, is_dir) {
        return Ok(Some(root.clone()));
    }
    if !directory(a) || !directory(b) {
        return Ok(None);
    }

    // A policy-rejected directory point need not exclude every descendant (for
    // example a control-file basename). Inspect sources, never deployed contents.
    for entry in [a, b] {
        if let MaterializationIntent::ScopedVirtualCheckout(scope) = &entry.intent
            && let Some((source, policy)) = &scope.source_policy
        {
            let candidates = walkdir::WalkDir::new(source)
                .into_iter()
                .filter_entry(|candidate| {
                    // Ignored directories cannot reopen descendants, unlike control-named
                    // directory points; pruning those would conceal real ownership.
                    !policy.is_ignored(candidate.path(), candidate.file_type().is_dir())
                });
            for candidate in candidates {
                let candidate = candidate?;
                let target = entry.target.join(candidate.path().strip_prefix(source)?);
                if target.starts_with(root)
                    && owns(a, &target, candidate.file_type().is_dir())
                    && owns(b, &target, candidate.file_type().is_dir())
                {
                    return Ok(Some(target));
                }
            }
        }
    }
    Ok(None)
}

/// Reject file ancestors even on platforms that report their children as absent.
pub(crate) fn validate_directory_ancestors(path: &Path) -> anyhow::Result<()> {
    use anyhow::Context as _;

    for ancestor in path
        .ancestors()
        .skip(1)
        .filter(|path| !path.as_os_str().is_empty())
    {
        match fs::metadata(ancestor) {
            Ok(metadata) => {
                anyhow::ensure!(
                    metadata.is_dir(),
                    "ancestor '{}' is not a directory",
                    ancestor.display()
                );
                // The nearest existing directory proves its own parents are traversable.
                return Ok(());
            }
            // Missing intermediate directories are valid prospective destinations;
            // Windows also uses NotFound for children of files, so keep looking.
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(error).with_context(|| {
                    format!("failed to inspect ancestor '{}'", ancestor.display())
                });
            }
        }
    }
    Ok(())
}

pub(crate) fn check(tree: &DesiredTree) -> Vec<OwnershipIssue> {
    let mut diagnostics = Vec::new();
    if let Err(error) = directory_metadata(tree) {
        diagnostics.push(OwnershipIssue {
            key: None,
            message: format!("{error:#}"),
        });
    }
    diagnostics.extend(check_namespaces(tree));
    diagnostics
}

/// Metadata checks are separate in a partial report: enumerating metadata
/// for an excluded claim would rerun its failed safety validation.
pub(crate) fn check_namespaces(tree: &DesiredTree) -> Vec<OwnershipIssue> {
    let mut diagnostics = Vec::new();
    // Resolve parent aliases once per entry, retaining managed symlink leaves as
    // deployment locations rather than accidentally claiming their referents.
    let locations: Vec<_> = tree
        .entries()
        .iter()
        .map(|entry| {
            match (|| -> anyhow::Result<PathBuf> {
                // Replaced scaffold links no longer alias their old referents, even
                // when resolving through the current directory link would succeed.
                match tree.blocking_scaffold(&entry.target)? {
                    Some(parent) => Ok(entry
                        .access
                        .fs
                        .location(&parent)?
                        .join(entry.target.strip_prefix(parent)?)),
                    None => entry.access.fs.location(&entry.target),
                }
            })() {
                Ok(location) => Some(location),
                Err(error) => {
                    diagnostics.push(OwnershipIssue {
                        key: None,
                        message: format!(
                            "cannot resolve ownership location '{}': {error:#}",
                            entry.target.display()
                        ),
                    });
                    None
                }
            }
        })
        .collect();
    let entries = tree.entries();
    // Pairs outside this set have unrelated targets and locations and no
    // projection, so `conflict` would return no conflict and no error for them.
    let mut candidates = std::collections::BTreeSet::new();
    add_related_pairs(
        &entries
            .iter()
            .map(|entry| Some(entry.target.as_path()))
            .collect::<Vec<_>>(),
        &mut candidates,
    );
    add_related_pairs(
        &locations.iter().map(|l| l.as_deref()).collect::<Vec<_>>(),
        &mut candidates,
    );
    for (index, entry) in entries.iter().enumerate() {
        if has_projection(entry) {
            for other in (0..entries.len()).filter(|other| *other != index) {
                candidates.insert((index.min(other), index.max(other)));
            }
        }
    }
    let leaf_cache = LeafCache::default();
    // Sorted pairs keep diagnostics in the order the full scan produced them.
    for (index, other_index) in candidates {
        {
            let (a, b) = (&entries[index], &entries[other_index]);
            let (a_owner, a_source) = owner(a);
            let (b_owner, b_source) = owner(b);
            let conflict = conflict_in(a, b, Some(&leaf_cache)).and_then(|lexical| {
                if lexical.is_some() {
                    return Ok(lexical);
                }
                let (Some(a_location), Some(b_location)) =
                    (&locations[index], &locations[other_index])
                else {
                    return Ok(None);
                };
                // Most pairs are unrelated; avoid cloning intents/content unless
                // their resolved namespaces can actually intersect.
                if !a_location.starts_with(b_location) && !b_location.starts_with(a_location) {
                    return Ok(None);
                }
                let mut physical_a = a.clone();
                let mut physical_b = b.clone();
                physical_a.target = a_location.clone();
                physical_b.target = b_location.clone();
                conflict_in(&physical_a, &physical_b, None)
            });
            let (witness, reason) = match conflict {
                Ok(Some(conflict)) => conflict,
                Ok(None) => continue,
                Err(error) => {
                    diagnostics.push(OwnershipIssue {
                        key: None,
                        message: format!("cannot inspect ownership sources: {error}"),
                    });
                    continue;
                }
            };
            let mut owners = [
                format!("{a_owner}: {a_source} -> {}", a.target.display()),
                format!("{b_owner}: {b_source} -> {}", b.target.display()),
            ];
            owners.sort();
            let mut claims = [
                ClaimIdentity {
                    overlay: a_owner.to_owned(),
                    source: a_source,
                    target: a.target.clone(),
                },
                ClaimIdentity {
                    overlay: b_owner.to_owned(),
                    source: b_source,
                    target: b.target.clone(),
                },
            ];
            claims.sort();
            let key = ConflictKey {
                claims,
                reason: reason.clone(),
            };
            diagnostics.push(OwnershipIssue {
                key: Some(key),
                message: format!(
                    "conflicting target ownership at '{}': {} conflicts with {} ({reason})",
                    witness.display(),
                    owners[0],
                    owners[1]
                ),
            });
        }
    }
    diagnostics
}

/// Resolve identities before comparing: a login name and its numeric ID agree.
pub(crate) fn merge_directory_permissions(
    a: &crate::overlays::Permissions,
    b: &crate::overlays::Permissions,
) -> anyhow::Result<crate::overlays::Permissions> {
    use crate::overlays::{Identity, Permissions};
    fn identity(
        a: &Option<Identity>,
        b: &Option<Identity>,
        group: bool,
    ) -> anyhow::Result<Option<Identity>> {
        let resolve = |value: &Option<Identity>| {
            value
                .as_ref()
                .map(|value| crate::target_fs::resolve_identity(value, group))
                .transpose()
        };
        let (a, b) = (resolve(a)?, resolve(b)?);
        anyhow::ensure!(
            a.is_none() || b.is_none() || a == b,
            "incompatible directory-wide {} requirements ({a:?} versus {b:?})",
            if group { "group" } else { "ownership" }
        );
        Ok(a.or(b).map(Identity::Id))
    }
    anyhow::ensure!(
        a.mode.is_none() || b.mode.is_none() || a.mode == b.mode,
        "incompatible directory-wide mode requirements ({:?} versus {:?})",
        a.mode,
        b.mode
    );
    Ok(Permissions {
        mode: a.mode.or(b.mode),
        owner: identity(&a.owner, &b.owner, false)?,
        group: identity(&a.group, &b.group, true)?,
    })
}

pub(crate) fn directory_metadata(
    tree: &DesiredTree,
) -> anyhow::Result<std::collections::BTreeMap<PathBuf, crate::overlays::Permissions>> {
    directory_metadata_many(std::slice::from_ref(tree))
}

pub(crate) fn directory_metadata_many(
    trees: &[DesiredTree],
) -> anyhow::Result<std::collections::BTreeMap<PathBuf, crate::overlays::Permissions>> {
    use anyhow::Context as _;
    let mut directories =
        std::collections::BTreeMap::<PathBuf, (crate::target_fs::Access, String)>::new();
    // Keep each root's scaffold decisions and rendering while comparing all physical containers.
    for (tree, entry) in trees
        .iter()
        .flat_map(|tree| tree.entries().iter().map(move |entry| (tree, entry)))
    {
        let assignments = if entry.intent.is_virtual_checkout() {
            crate::materialize::virtual_checkout::metadata::directory_assignments(entry)?
        } else if matches!(entry.intent, MaterializationIntent::Directory) {
            vec![(entry.target.clone(), entry.access.clone())]
        } else {
            continue;
        };
        let (overlay, source) = owner(entry);
        for (path, mut access) in assignments {
            // A scaffold replacement severs the old alias; compare the prospective
            // location instead of imposing metadata on its former referent.
            let location = match tree.blocking_scaffold(&path)? {
                Some(parent) => access
                    .fs
                    .location(&parent)?
                    .join(path.strip_prefix(parent)?),
                None => access.fs.location(&path)?,
            };
            let participant = format!("{overlay}: {source} -> {}", path.display());
            if let Some((previous, participants)) = directories.get_mut(&location) {
                let context = || {
                    format!(
                        "conflicting directory metadata at '{}': {} conflicts with {}; use compatible directory policies or remap the target",
                        location.display(),
                        participants,
                        participant
                    )
                };
                anyhow::ensure!(
                    previous.fs.is_privileged() == access.fs.is_privileged(),
                    "{} (incompatible sudo policy)",
                    context()
                );
                previous.permissions =
                    merge_directory_permissions(&previous.permissions, &access.permissions)
                        .with_context(context)?;
                participants.push_str(&format!(", {participant}"));
            } else {
                access.permissions =
                    merge_directory_permissions(&Default::default(), &access.permissions)?;
                directories.insert(location, (access, participant));
            }
        }
    }
    Ok(directories
        .into_iter()
        .map(|(path, (access, _))| (path, access.permissions))
        .collect())
}

/// One concrete file of a checkout projection, compared as a standalone entry.
struct Leaf {
    entry: DesiredEntry,
    /// Resolved on first use and kept: resolving it reads every ancestor link.
    location: std::cell::RefCell<Option<PathBuf>>,
}

impl Leaf {
    fn location(&self) -> anyhow::Result<PathBuf> {
        if let Some(location) = self.location.borrow().as_ref() {
            return Ok(location.clone());
        }
        let location = self.entry.access.fs.location(&self.entry.target)?;
        *self.location.borrow_mut() = Some(location.clone());
        Ok(location)
    }
}

/// Leaves of the projections in one entry slice, by entry address. Comparing
/// every pair of entries otherwise rebuilt each leaf (including its source-rule
/// resolution and path resolution) once per partner. An address is only a valid
/// key while the slice it points into is borrowed, so callers pass a cache only
/// for entries of that slice, never for temporary copies.
#[derive(Default)]
struct LeafCache(std::cell::RefCell<std::collections::HashMap<usize, std::rc::Rc<Vec<Leaf>>>>);

fn projection_leaves(
    projection: &DesiredEntry,
    scope: &crate::desired::CheckoutScope,
    paths: &std::collections::BTreeSet<PathBuf>,
    cache: Option<&LeafCache>,
) -> std::rc::Rc<Vec<Leaf>> {
    let key = projection as *const DesiredEntry as usize;
    if let Some(cache) = cache
        && let Some(leaves) = cache.0.borrow().get(&key)
    {
        return leaves.clone();
    }
    let leaves: std::rc::Rc<Vec<Leaf>> = std::rc::Rc::new(
        paths
            .iter()
            .filter(|path| scope.owns_target(path))
            .map(|path| Leaf {
                // Do not clone the whole projection inventory for every leaf comparison.
                entry: DesiredEntry {
                    access: projection.access.child(path),
                    target: projection.target.join(path),
                    provenance: projection.provenance.clone(),
                    intent: MaterializationIntent::SymlinkFile {
                        source: path.clone(),
                        link_type: crate::actions::symlink::LinkType::Soft,
                    },
                    permissions: projection.permissions,
                },
                location: Default::default(),
            })
            .collect(),
    );
    if let Some(cache) = cache {
        cache.0.borrow_mut().insert(key, leaves.clone());
    }
    leaves
}

pub(crate) fn conflict(
    a: &DesiredEntry,
    b: &DesiredEntry,
) -> anyhow::Result<Option<(PathBuf, String)>> {
    conflict_in(a, b, None)
}

fn conflict_in(
    a: &DesiredEntry,
    b: &DesiredEntry,
    cache: Option<&LeafCache>,
) -> anyhow::Result<Option<(PathBuf, String)>> {
    if a.target == b.target
        && directory(a)
        && directory(b)
        && ownership_conflicts(&a.access.permissions, &b.access.permissions)?
    {
        // Shared containers cannot satisfy different file-wide owners, regardless of apply order.
        return Ok(Some((
            a.target.clone(),
            "incompatible directory-wide ownership on a shared target".to_owned(),
        )));
    }
    // A declared Git checkout ensures repository presence; this overlay's own
    // content is intentionally materialized inside it as a separate operation.
    if owner_name(a) == owner_name(b)
        && (matches!(a.intent, MaterializationIntent::Checkout)
            || matches!(b.intent, MaterializationIntent::Checkout))
    {
        return Ok(None);
    }
    for (projection, other) in [(a, b), (b, a)] {
        if let MaterializationIntent::ScopedVirtualCheckout(scope) = &projection.intent
            && let Some(paths) = &scope.projection
        {
            // Containers are shared; compare concrete leaves so file ancestors still conflict.
            for leaf in projection_leaves(projection, scope, paths, cache).iter() {
                if let Some(issue) = conflict_in(&leaf.entry, other, cache)? {
                    return Ok(Some(issue));
                }
                let location = leaf.location()?;
                if location != leaf.entry.target {
                    // Shared roots can contain deeper aliases; resolving only the root misses them.
                    let mut physical = leaf.entry.clone();
                    physical.target = location;
                    if let Some(issue) = conflict_in(&physical, other, cache)? {
                        return Ok(Some(issue));
                    }
                }
            }
            return Ok(None);
        }
    }
    if scaffold(a) || scaffold(b) {
        let (scaffold, other) = if scaffold(a) { (a, b) } else { (b, a) };
        if directory(other) || !scaffold.target.starts_with(&other.target) {
            return Ok(None);
        }
    }
    let reason = match (&a.intent, &b.intent) {
        (
            MaterializationIntent::PartialFile {
                marker: am,
                content: ac,
            },
            MaterializationIntent::PartialFile {
                marker: bm,
                content: bc,
            },
        ) if a.target == b.target => {
            if am == bm {
                format!("duplicate partial marker '{am}'")
            } else if a.access.fs.is_privileged() != b.access.fs.is_privileged() {
                "incompatible sudo policy on shared partial target".to_owned()
            } else if ownership_conflicts(&a.access.permissions, &b.access.permissions)? {
                "incompatible file-wide ownership on partial blocks".to_owned()
            } else if a.permissions.is_some()
                && b.permissions.is_some()
                && a.permissions != b.permissions
            {
                "incompatible file-wide permissions on partial blocks".to_owned()
            } else {
                // Validate both prospective blocks before apply order can hide a nested claim.
                for (marker, content) in [(am, ac), (bm, bc)] {
                    let rendered = crate::actions::partial::append_block("", marker, content);
                    if let Err(error) =
                        crate::actions::partial::validate_independent_blocks(&rendered, &[am, bm])
                    {
                        return Ok(Some((a.target.clone(), error.to_string())));
                    }
                }
                return Ok(None);
            }
        }
        _ => "overlapping managed namespaces".to_owned(),
    };
    Ok(overlap(a, b)?.map(|witness| (witness, reason)))
}

fn ownership_conflicts(
    a: &crate::overlays::Permissions,
    b: &crate::overlays::Permissions,
) -> anyhow::Result<bool> {
    for (left, right, group) in [(&a.owner, &b.owner, false), (&a.group, &b.group, true)] {
        if let (Some(left), Some(right)) = (left, right)
            && crate::target_fs::resolve_identity(left, group)?
                != crate::target_fs::resolve_identity(right, group)?
        {
            return Ok(true);
        }
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use assert_fs::TempDir;
    use assert_fs::prelude::*;
    use rstest::rstest;

    use crate::exec::Context;
    use crate::lint::{LintResult, lint_overlay_with_context, lint_repository_with_context};
    use crate::overlays::Repository;

    #[cfg(unix)]
    #[test]
    fn ancestor_inspection_error_names_the_attempted_path() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("file");
        fs::write(&file, "").unwrap();
        let ancestor = file.join("child");

        let error = super::validate_directory_ancestors(&ancestor.join("leaf")).unwrap_err();
        assert!(error.to_string().contains(&*ancestor.to_string_lossy()));
        assert_eq!(
            error.downcast_ref::<std::io::Error>().unwrap().kind(),
            std::io::ErrorKind::NotADirectory
        );
    }

    #[cfg(unix)]
    #[test]
    fn shared_directory_identity_names_and_numeric_ids_describe_the_same_requirement() {
        use crate::overlays::{Identity, Permissions};
        let name = Identity::Name("root".into());
        let id = crate::target_fs::resolve_identity(&name, false).unwrap();
        let named = Permissions {
            owner: Some(name),
            ..Default::default()
        };
        let numeric = Permissions {
            owner: Some(Identity::Id(id)),
            ..Default::default()
        };
        for (first, second) in [(&named, &numeric), (&numeric, &named)] {
            assert_eq!(
                super::merge_directory_permissions(first, second).unwrap(),
                numeric
            );
        }
    }

    #[test]
    fn shared_directory_ownership_conflicts_are_rejected_before_reconciliation() {
        use crate::desired::{DesiredEntry, DesiredTree, MaterializationIntent, Provenance};
        let temp = TempDir::new().unwrap();
        let entry = |name: &str, uid| {
            let mut access = crate::target_fs::Access::default();
            access.permissions.owner = Some(crate::overlays::Identity::Id(uid));
            DesiredEntry {
                access,
                target: temp.path().to_owned(),
                provenance: Provenance::Overlay {
                    overlay: name.into(),
                    source: temp.path().join(name),
                    default_branch: None,
                },
                intent: MaterializationIntent::Directory,
                permissions: None,
            }
        };
        let desired = DesiredTree::from_entries(vec![entry("first", 1), entry("second", 2)]);
        assert!(
            desired
                .validate_ownership()
                .unwrap_err()
                .to_string()
                .contains("directory-wide ownership")
        );
    }

    fn fixture() -> (TempDir, std::sync::Arc<Context>) {
        let temp = TempDir::new().unwrap();
        temp.child("source").create_dir_all().unwrap();
        let context = Context::builder()
            .repository(Repository::new(temp.path().join("source")))
            .root(temp.path().join("target"))
            .build();
        (temp, context)
    }

    fn write(temp: &TempDir, path: &str, content: &str) {
        temp.child(format!("source/{path}"))
            .write_str(content)
            .unwrap();
    }

    fn conflicts(result: &LintResult) -> Vec<&crate::lint::Diagnostic> {
        result
            .diagnostics
            .iter()
            .filter(|diag| diag.message.contains("conflicting target ownership"))
            .collect()
    }

    #[rstest]
    #[case(false)]
    #[case(true)]
    fn composed_collisions_identify_both_sources_and_the_resolved_target(#[case] transitive: bool) {
        let (temp, context) = fixture();
        write(
            &temp,
            "selected/over.yaml",
            if transitive {
                "uses: [middle]"
            } else {
                "uses: [dependency]"
            },
        );
        if transitive {
            write(&temp, "middle/over.yaml", "uses: [dependency]");
        }
        write(&temp, "selected/config/editor", "selected");
        write(&temp, "dependency/over.yaml", "target: '~'");
        write(&temp, "dependency/config/editor", "dependency");
        let result = lint_overlay_with_context(&context, "selected", true).unwrap();
        let diagnostics = conflicts(&result);
        assert_eq!(diagnostics.len(), 1, "{result:?}");
        let diagnostic = diagnostics[0];
        // Diagnostics retain native paths; assertions must also work on Windows.
        let message = diagnostic.message.replace('\\', "/");
        for expected in ["selected", "dependency", "config/editor", "target"] {
            assert!(message.contains(expected), "{diagnostic:?}");
        }
        assert!(diagnostic.hint.as_ref().unwrap().contains("remap"));
        assert!(
            conflicts(&lint_overlay_with_context(&context, "selected", false).unwrap()).is_empty()
        );
    }

    #[test]
    fn diamonds_and_multiple_selected_roots_report_each_real_conflict_once() {
        let (temp, context) = fixture();
        for (name, config) in [
            ("selected", "uses: [left, right]"),
            ("left", "uses: [shared]"),
            ("right", "uses: [shared]"),
            ("shared", "target: '~'"),
        ] {
            write(&temp, &format!("{name}/over.yaml"), config);
        }
        write(&temp, "shared/config/editor", "shared");
        let clean = lint_repository_with_context(&context);
        assert!(!clean.has_errors(), "{clean:?}");
        write(&temp, "left/config/editor", "left");
        let result = lint_repository_with_context(&context);
        assert_eq!(conflicts(&result).len(), 1, "{result:?}");
    }

    #[rstest]
    #[case("exclude: [config]", false)]
    #[case("target: '~/elsewhere'", false)]
    #[case("target: '~'", true)]
    fn exclusions_and_distinct_targets_limit_ownership(
        #[case] dependency: &str,
        #[case] collides: bool,
    ) {
        let (temp, context) = fixture();
        write(&temp, "selected/over.yaml", "uses: [dependency]");
        write(&temp, "dependency/over.yaml", dependency);
        write(&temp, "selected/config/editor", "selected");
        write(&temp, "dependency/config/editor", "dependency");
        let result = lint_overlay_with_context(&context, "selected", true).unwrap();
        assert_eq!(!conflicts(&result).is_empty(), collides, "{result:?}");
    }

    #[test]
    fn unrelated_overlays_are_not_an_implicit_composition() {
        let (temp, context) = fixture();
        for name in ["a", "b"] {
            write(&temp, &format!("{name}/over.yaml"), "target: '~'");
            write(&temp, &format!("{name}/same"), name);
        }
        let result = lint_repository_with_context(&context);
        assert!(!result.has_errors(), "{result:?}");
    }

    #[test]
    fn repository_lint_loads_descriptorless_dependencies_and_normalized_references() {
        let (temp, context) = fixture();
        write(&temp, "selected/over.yaml", "uses: ['./dependency/']");
        write(&temp, "selected/same", "selected");
        write(&temp, "dependency/same", "dependency");
        let result = lint_repository_with_context(&context);
        assert_eq!(conflicts(&result).len(), 1, "{result:?}");
        assert!(
            !result
                .diagnostics
                .iter()
                .any(|diag| diag.message.contains("non-existent"))
        );
    }

    #[test]
    fn ignored_source_entries_do_not_claim_targets() {
        let (temp, context) = fixture();
        write(&temp, "selected/over.yaml", "uses: [dependency]");
        write(&temp, "selected/config/editor", "selected");
        write(&temp, "dependency/over.yaml", "target: '~'");
        write(&temp, "dependency/.overignore", "config/\n");
        write(&temp, "dependency/config/editor", "ignored");
        let result = lint_overlay_with_context(&context, "selected", true).unwrap();
        assert!(!result.has_errors(), "{result:?}");
    }

    #[cfg(unix)]
    #[rstest]
    #[case(false)]
    #[case(true)]
    #[tokio::test]
    async fn replaced_scaffold_links_have_independent_prospective_ownership(
        #[case] external_partial: bool,
    ) {
        let (temp, context) = fixture();
        temp.child("foreign/settings")
            .write_str("foreign content\n")
            .unwrap();
        temp.child("target").create_dir_all().unwrap();
        std::os::unix::fs::symlink(temp.path().join("foreign"), context.root.join("first"))
            .unwrap();
        write(
            &temp,
            "selected/over.yaml",
            "uses: [dependency]\ntarget: '~/first'",
        );
        write(&temp, "selected/settings", "first managed file");
        if external_partial {
            write(&temp, "dependency/over.yaml", "target: '~'");
            write(
                &temp,
                "dependency/block.partial.yaml",
                &format!(
                    "target: '{}'\nmarker: external\ncontent: external managed block",
                    temp.path().join("foreign/settings").display()
                ),
            );
        } else {
            std::os::unix::fs::symlink(temp.path().join("foreign"), context.root.join("second"))
                .unwrap();
            write(&temp, "dependency/over.yaml", "target: '~/second'");
            write(&temp, "dependency/settings", "second managed file");
        }
        let context = Context::builder()
            .repository(context.repository.clone())
            .root(context.root.clone())
            .force(true)
            .no_prompt(true)
            .build();
        let overlay = context.repository.get("selected").unwrap();
        let desired = crate::desired::DesiredTree::build(&context, &overlay).unwrap();
        desired.validate_ownership().unwrap();
        overlay.apply(&context).await.unwrap();
        assert!(!context.root.join("first").is_symlink());
        assert_eq!(
            fs::read_to_string(context.root.join("first/settings")).unwrap(),
            "first managed file"
        );
        let foreign = fs::read_to_string(temp.path().join("foreign/settings")).unwrap();
        if external_partial {
            // Only the explicitly external partial may edit the old referent.
            assert!(foreign.starts_with("foreign content\n"));
            assert!(foreign.contains("external managed block"));
            assert!(!foreign.contains("first managed file"));
        } else {
            assert_eq!(foreign, "foreign content\n");
            assert!(!context.root.join("second").is_symlink());
            assert_eq!(
                fs::read_to_string(context.root.join("second/settings")).unwrap(),
                "second managed file"
            );
        }
    }

    #[cfg(unix)]
    #[rstest]
    #[case(false, false)]
    #[case(true, false)]
    #[case(false, true)]
    #[case(true, true)]
    fn directory_aliases_cannot_hide_file_or_partial_ownership(
        #[case] applied: bool,
        #[case] partial: bool,
    ) {
        let (temp, context) = fixture();
        // Keep the alias outside managed scaffolds so it survives reconciliation.
        fs::create_dir_all(context.root.join("real/nested")).unwrap();
        std::os::unix::fs::symlink(context.root.join("real"), context.root.join("alias")).unwrap();
        write(
            &temp,
            "selected/over.yaml",
            "uses: [dependency]\ntarget: '~/real/nested'",
        );
        write(&temp, "dependency/over.yaml", "target: '~/alias/nested'");
        if partial {
            write(
                &temp,
                "selected/block.partial.yaml",
                "target: '~/real/nested/settings'\nmarker: shared\ncontent: selected",
            );
            write(
                &temp,
                "dependency/block.partial.yaml",
                "target: '~/alias/nested/settings'\nmarker: shared\ncontent: dependency",
            );
            if applied {
                fs::write(
                    context.root.join("real/nested/settings"),
                    "existing partial content",
                )
                .unwrap();
            }
        } else {
            write(&temp, "selected/settings", "selected");
            write(&temp, "dependency/settings", "dependency");
            if applied {
                std::os::unix::fs::symlink(
                    context.repository.root.join("selected/settings"),
                    context.root.join("real/nested/settings"),
                )
                .unwrap();
            }
        }
        let result = lint_overlay_with_context(&context, "selected", true).unwrap();
        assert_eq!(conflicts(&result).len(), 1, "{result:?}");
    }

    #[rstest]
    #[case(false)]
    #[case(true)]
    fn incompatible_sidecars_and_ordinary_files_conflict_within_one_overlay(#[case] partial: bool) {
        let (temp, context) = fixture();
        write(&temp, "selected/over.yaml", "target: '~'");
        write(&temp, "selected/settings", "ordinary file");
        if partial {
            write(
                &temp,
                "selected/block.partial.yaml",
                "target: '~/settings'\ncontent: managed block",
            );
        } else {
            write(&temp, "selected/settings.link.yaml", "target: '~/referent'");
        }
        let result = lint_overlay_with_context(&context, "selected", true).unwrap();
        assert_eq!(conflicts(&result).len(), 1, "{result:?}");
        assert!(conflicts(&result)[0].message.contains("settings"));
    }

    #[test]
    fn whole_directory_links_cannot_expose_excluded_contents() {
        let (temp, context) = fixture();
        write(
            &temp,
            "selected/over.yaml",
            "exclude: [config/private]\nrules:\n  - {path: config, mode: symlink-directory}",
        );
        write(&temp, "selected/config/private", "excluded");
        let result = lint_overlay_with_context(&context, "selected", true).unwrap();
        assert!(
            result
                .diagnostics
                .iter()
                .any(|diag| diag.message.contains("would expose ignored content")),
            "{result:?}"
        );
    }

    #[test]
    fn ambiguous_target_destinations_are_configuration_errors() {
        let (temp, context) = fixture();
        write(
            &temp,
            "selected/over.yaml",
            "rules:\n  - {path: first, target: '~/mapped'}\n  - {path: second, target: '~/mapped/nested'}",
        );
        write(&temp, "selected/first/file", "first");
        write(&temp, "selected/second/file", "second");
        let result = lint_overlay_with_context(&context, "selected", true).unwrap();
        assert!(result.has_errors(), "{result:?}");
        assert!(
            result
                .diagnostics
                .iter()
                .any(|diag| diag.message.contains("ambiguous source path") && diag.hint.is_some()),
            "{result:?}"
        );
    }

    #[rstest]
    #[case("symlink", false)]
    #[case("symlink-directory", true)]
    #[case("checkout", false)]
    fn directory_materialization_controls_namespace_ownership(
        #[case] mode: &str,
        #[case] collides: bool,
    ) {
        let (temp, context) = fixture();
        write(
            &temp,
            "selected/over.yaml",
            &format!("uses: [dependency]\nrules:\n  - {{path: config, mode: {mode}}}"),
        );
        write(&temp, "selected/config/first", "selected");
        write(&temp, "dependency/over.yaml", "target: '~'");
        write(&temp, "dependency/config/second", "dependency");
        let result = lint_overlay_with_context(&context, "selected", true).unwrap();
        assert_eq!(!conflicts(&result).is_empty(), collides, "{result:?}");
    }

    #[test]
    fn a_file_conflicts_with_another_owners_required_directory() {
        let (temp, context) = fixture();
        write(&temp, "selected/over.yaml", "uses: [dependency]");
        write(&temp, "selected/config", "file");
        write(&temp, "dependency/over.yaml", "target: '~'");
        write(&temp, "dependency/config/editor", "nested");
        let result = lint_overlay_with_context(&context, "selected", true).unwrap();
        assert!(!conflicts(&result).is_empty(), "{result:?}");
    }

    #[test]
    fn directory_mappings_collide_at_their_resolved_destinations() {
        let (temp, context) = fixture();
        write(
            &temp,
            "selected/over.yaml",
            "uses: [dependency]\nrules:\n  - {path: config, target: '~/mapped'}",
        );
        write(&temp, "selected/config/editor", "selected");
        write(&temp, "dependency/over.yaml", "target: '~'");
        write(&temp, "dependency/mapped/editor", "dependency");
        let result = lint_overlay_with_context(&context, "selected", true).unwrap();
        assert_eq!(conflicts(&result).len(), 1, "{result:?}");
        assert!(
            conflicts(&result)[0]
                .message
                .replace('\\', "/")
                .contains("mapped/editor")
        );
    }

    #[test]
    fn independently_mapped_checkout_holes_can_be_owned_by_another_overlay() {
        let (temp, context) = fixture();
        write(
            &temp,
            "selected/over.yaml",
            "uses: [dependency]\nmode: checkout\nrules:\n  - {path: config, target: '~/outside'}",
        );
        write(&temp, "selected/config/editor", "mapped");
        write(&temp, "selected/ordinary", "ordinary");
        write(&temp, "dependency/over.yaml", "target: '~'");
        write(&temp, "dependency/config/editor", "dependency");
        let result = lint_overlay_with_context(&context, "selected", true).unwrap();
        assert!(!result.has_errors(), "{result:?}");
    }

    #[cfg(unix)]
    #[rstest]
    #[case("exclude: [private]", "private")]
    #[case("", ".git")]
    #[case("", "ignored")]
    fn checkout_hole_checks_do_not_read_policy_rejected_subtrees(
        #[case] config: &str,
        #[case] rejected: &str,
    ) {
        use std::os::unix::fs::PermissionsExt;

        let (temp, context) = fixture();
        write(
            &temp,
            "selected/over.yaml",
            &format!(
                "uses: [dependency]\nmode: checkout\nrules:\n  - {{path: config, target: '~/outside'}}\n{config}"
            ),
        );
        write(&temp, "selected/config/editor", "mapped");
        write(&temp, "selected/ordinary", "ordinary");
        write(&temp, "selected/.overignore", "ignored/\n");
        write(&temp, &format!("selected/{rejected}/secret"), "excluded");
        write(
            &temp,
            "dependency/over.yaml",
            "rules:\n  - {path: config, mode: symlink-directory}",
        );
        write(&temp, "dependency/config/editor", "independent");
        let overlay = context.repository.get("selected").unwrap();
        let desired = crate::desired::DesiredTree::build(&context, &overlay).unwrap();
        let path = temp.path().join(format!("source/selected/{rejected}"));
        let permissions = fs::metadata(&path).unwrap().permissions();
        // Restrict only this fixture, and restore it before any fallible assertions.
        fs::set_permissions(&path, fs::Permissions::from_mode(0o0)).unwrap();
        let unreadable = fs::read_dir(&path).is_err();
        let result = desired.validate_ownership();
        fs::set_permissions(&path, permissions).unwrap();
        if !unreadable {
            // Root can bypass fixture permissions, so cannot reproduce this failure.
            tracing::warn!("permission regression requires an unprivileged test process");
            return;
        }
        result.unwrap();
    }

    #[test]
    fn control_named_directory_points_do_not_hide_selected_descendant_conflicts() {
        use crate::desired::{
            CheckoutScope, DesiredEntry, DesiredTree, MaterializationIntent, Provenance,
        };
        use crate::overlays::ignore::SourcePolicy;

        let (temp, context) = fixture();
        write(&temp, "selected/over.yaml", "mode: checkout");
        write(
            &temp,
            "selected/block.partial.yaml/selected",
            "selected descendant",
        );
        let overlay = context.repository.get("selected").unwrap();
        let source = overlay.root.clone();
        let policy =
            std::sync::Arc::new(SourcePolicy::new(&context.repository.root, &overlay).unwrap());
        let entry = DesiredEntry {
            access: Default::default(),
            target: context.root.clone(),
            provenance: Provenance::Overlay {
                overlay: "selected".into(),
                source: source.clone(),
                default_branch: None,
            },
            intent: MaterializationIntent::ScopedVirtualCheckout(CheckoutScope {
                source_policy: Some((source, policy)),
                ..Default::default()
            }),
            permissions: None,
        };
        let other = DesiredEntry {
            access: Default::default(),
            target: context.root.join("block.partial.yaml"),
            provenance: Provenance::Overlay {
                overlay: "dependency".into(),
                source: temp.path().join("dependency"),
                default_branch: None,
            },
            intent: MaterializationIntent::VirtualCheckout,
            permissions: None,
        };
        let error = DesiredTree::from_entries(vec![entry, other])
            .validate_ownership()
            .unwrap_err();
        // Joining components separately avoids mixed separators in Windows display paths.
        let witness = context.root.join("block.partial.yaml").join("selected");
        assert!(
            error.to_string().contains(&witness.display().to_string()),
            "{error:#}"
        );
        assert!(error.to_string().contains("conflicting target ownership"));
    }

    #[rstest]
    #[case("one", "two", "600", "600", false)]
    #[case("one", "one", "600", "600", true)]
    #[case("one", "two", "600", "644", true)]
    fn partial_blocks_share_only_compatible_markers_and_file_permissions(
        #[case] first: &str,
        #[case] second: &str,
        #[case] first_mode: &str,
        #[case] second_mode: &str,
        #[case] collides: bool,
    ) {
        let (temp, context) = fixture();
        write(
            &temp,
            "selected/over.yaml",
            &format!("uses: [dependency]\npermissions: '{first_mode}'"),
        );
        write(
            &temp,
            "dependency/over.yaml",
            &format!("permissions: '{second_mode}'"),
        );
        for (name, marker) in [("selected", first), ("dependency", second)] {
            write(
                &temp,
                &format!("{name}/shell.partial.yaml"),
                &format!("target: '~/shell'\nmarker: {marker}\ncontent: managed"),
            );
        }
        let result = lint_overlay_with_context(&context, "selected", true).unwrap();
        assert_eq!(!conflicts(&result).is_empty(), collides, "{result:?}");
    }

    #[test]
    fn unresolved_destinations_do_not_hide_other_composition_conflicts() {
        let (temp, context) = fixture();
        write(&temp, "broken/over.yaml", "target: '~/{{ data.missing }}'");
        write(&temp, "selected/over.yaml", "uses: [dependency]");
        write(&temp, "dependency/over.yaml", "target: '~'");
        write(&temp, "selected/same", "selected");
        write(&temp, "dependency/same", "dependency");
        let result = lint_repository_with_context(&context);
        assert!(
            result
                .diagnostics
                .iter()
                .any(|diag| diag.overlay == "broken" && diag.message.contains("undefined")),
            "{result:?}"
        );
        assert_eq!(conflicts(&result).len(), 1);
    }

    #[test]
    fn dependency_targets_do_not_consume_their_consumers_local_metadata() {
        let (temp, context) = fixture();
        write(
            &temp,
            "shared/over.yaml",
            "target: '~/{{ data.destination | default(\"fallback\") }}'",
        );
        write(&temp, "shared/file", "shared");
        for (name, target) in [("first", "first"), ("second", "second")] {
            write(
                &temp,
                &format!("{name}/over.yaml"),
                &format!("uses: [shared]\ntarget: '~/{target}'\ndata: {{destination: {target}}}"),
            );
            write(&temp, &format!("{name}/file"), name);
        }
        let result = lint_repository_with_context(&context);
        assert!(conflicts(&result).is_empty(), "{result:?}");
    }
}
