//! Deployment authority stops at the backing source, even inside a shared target.

use std::collections::BTreeSet;
use std::fmt;
use std::path::{Component, Path, PathBuf};

use anyhow::{Result, ensure};
use git2::Repository;

use crate::desired::{CheckoutScope, DesiredEntry, Provenance};
use crate::overlays::mapping;
use crate::target_fs::Access;

use super::{git, state::VirtualCheckoutRecord};

pub(crate) const UNAPPLY_LEGACY_SYMLINK_HINT: &str =
    "; for deployed symlinks, unapply the old layout first";

#[derive(Debug)]
pub(crate) struct ProtectedSourceOverlap {
    pub(crate) destination: PathBuf,
    pub(crate) overlay: Option<String>,
    pub(crate) followed_leaf_alias: bool,
    pub(crate) leaf_alias_into_source: bool,
    protected_root: PathBuf,
}

impl fmt::Display for ProtectedSourceOverlap {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "virtual checkout destination '{}' overlaps protected source storage '{}'",
            self.destination.display(),
            self.protected_root.display()
        )?;
        if self.followed_leaf_alias {
            f.write_str(UNAPPLY_LEGACY_SYMLINK_HINT)?;
        }
        Ok(())
    }
}

impl std::error::Error for ProtectedSourceOverlap {}

pub(crate) struct SourceProtection {
    roots: BTreeSet<PathBuf>,
}

impl SourceProtection {
    pub(crate) fn validate_read_only_target(&self, entry: &DesiredEntry, link: bool) -> Result<()> {
        // Existing source links are valid deployments; replacing the link never writes its referent.
        let mut resolved = vec![
            mapping::absolute(&entry.target)?,
            resolve(&entry.target, &entry.access, false)?,
        ];
        if !link {
            resolved.push(resolve(&entry.target, &entry.access, true)?);
        }
        for path in resolved {
            for root in &self.roots {
                ensure!(
                    !path.starts_with(root)
                        && (matches!(
                            entry.intent,
                            crate::desired::MaterializationIntent::Directory
                        ) || !root.starts_with(&path)),
                    "read-only destination '{}' overlaps protected source storage '{}'",
                    entry.target.display(),
                    root.display()
                );
            }
        }
        Ok(())
    }
    pub(crate) fn new(repo: &Repository) -> Result<Self> {
        let mut roots = BTreeSet::new();
        for path in [Some(repo.path()), Some(repo.commondir()), repo.workdir()]
            .into_iter()
            .flatten()
        {
            roots.insert(mapping::physical(path)?);
        }
        if let Some(workdir) = repo.workdir() {
            // A gitfile can live outside the administrative directory it names.
            roots.insert(mapping::location(&workdir.join(".git"))?);
        }
        Ok(Self { roots })
    }

    pub(crate) fn validate_paths<'a>(
        &self,
        target: &Path,
        paths: impl IntoIterator<Item = &'a PathBuf>,
        access: &Access,
    ) -> Result<()> {
        self.validate_projected_paths(target, paths, access, None)
    }

    pub(crate) fn validate_projected_paths<'a>(
        &self,
        target: &Path,
        paths: impl IntoIterator<Item = &'a PathBuf>,
        access: &Access,
        scope: Option<&CheckoutScope>,
    ) -> Result<()> {
        self.validate_projected_paths_inner(target, paths, access, scope, false)
    }

    pub(crate) fn validate_initial_paths<'a>(
        &self,
        target: &Path,
        paths: impl IntoIterator<Item = &'a PathBuf>,
        access: &Access,
        scope: Option<&CheckoutScope>,
    ) -> Result<()> {
        self.validate_projected_paths_inner(target, paths, access, scope, true)
    }

    fn validate_projected_paths_inner<'a>(
        &self,
        target: &Path,
        paths: impl IntoIterator<Item = &'a PathBuf>,
        access: &Access,
        scope: Option<&CheckoutScope>,
        replacing_links: bool,
    ) -> Result<()> {
        for path in paths {
            ensure!(
                !path.as_os_str().is_empty()
                    && path
                        .components()
                        .all(|part| matches!(part, Component::Normal(_))),
                "invalid virtual checkout destination '{}'",
                path.display()
            );
            let link = scope.and_then(|scope| super::legacy::observation(scope, path));
            if let Some(link) = link {
                link.verify(target, path)?;
            }
            let path_access = access.child(path);
            // Initial checkout replaces a leaf link rather than writing through it.
            let leaf_link = replacing_links
                && path_access
                    .fs
                    .metadata(&target.join(path), false)
                    .is_ok_and(|metadata| metadata.is_symlink());
            self.validate_path(
                &target.join(path),
                &path_access,
                true,
                link.is_none() && !leaf_link,
            )?;
        }
        Ok(())
    }

    pub(crate) fn validate_container(&self, target: &Path, access: &Access) -> Result<()> {
        self.validate_path(target, access, false, true)
    }

    fn validate_path(
        &self,
        path: &Path,
        access: &Access,
        destructive: bool,
        follow_leaf: bool,
    ) -> Result<()> {
        // Check the entry location as well as its referent: replacing an alias
        // located inside the source is unsafe even when it points elsewhere.
        let location = resolve(path, access, false)?;
        let physical = if follow_leaf {
            resolve(path, access, true)?
        } else {
            location.clone()
        };
        let followed_leaf_alias = location != physical;
        for resolved in [&mapping::absolute(path)?, &location, &physical] {
            for root in &self.roots {
                if resolved.starts_with(root) || (destructive && root.starts_with(resolved)) {
                    return Err(ProtectedSourceOverlap {
                        destination: path.to_path_buf(),
                        overlay: None,
                        followed_leaf_alias,
                        // An overlap at the link's location alone says nothing about its referent.
                        leaf_alias_into_source: followed_leaf_alias
                            && self.roots.iter().any(|root| physical.starts_with(root)),
                        protected_root: root.clone(),
                    }
                    .into());
                }
            }
        }
        Ok(())
    }
}

fn resolve(path: &Path, access: &Access, follow_leaf: bool) -> Result<PathBuf> {
    if !follow_leaf {
        let absolute = mapping::absolute(path)?;
        if let (Some(parent), Some(name)) = (absolute.parent(), absolute.file_name()) {
            return Ok(resolve(parent, access, true)?.join(name));
        }
    }
    let mut ancestor = path.to_path_buf();
    let mut suffix = Vec::new();
    loop {
        let result = access.fs.physical(&ancestor);
        match result {
            Ok(mut resolved) => {
                for component in suffix.iter().rev() {
                    resolved.push(component);
                }
                return Ok(resolved);
            }
            // A planned file-to-directory transition has no physical children
            // yet; validate its existing file ancestor and append the suffix.
            Err(error)
                if error
                    .downcast_ref::<std::io::Error>()
                    .is_some_and(|error| error.kind() == std::io::ErrorKind::NotADirectory) =>
            {
                let Some(name) = ancestor.file_name() else {
                    return Err(error);
                };
                suffix.push(name.to_os_string());
                ancestor.pop();
            }
            Err(error) => return Err(error),
        }
    }
}

pub(crate) fn validate_entry(entry: &DesiredEntry) -> Result<()> {
    validate_entry_scoped(entry, None)
}

pub(crate) fn validate_entry_scoped(
    entry: &DesiredEntry,
    selection: Option<&crate::reporting::Paths>,
) -> Result<()> {
    if !entry.intent.is_virtual_checkout() {
        return Ok(());
    }
    let record = super::state::record_for_entry(entry)?;
    validate_entry_with_record_scoped(entry, record.as_ref(), selection)
}

pub(crate) fn validate_entry_with_record(
    entry: &DesiredEntry,
    record: Option<&VirtualCheckoutRecord>,
) -> Result<()> {
    validate_entry_with_record_scoped(entry, record, None)
}

pub(crate) fn validate_entry_with_record_scoped(
    entry: &DesiredEntry,
    record: Option<&VirtualCheckoutRecord>,
    selection: Option<&crate::reporting::Paths>,
) -> Result<()> {
    let Provenance::Overlay {
        source,
        default_branch,
        ..
    } = &entry.provenance
    else {
        anyhow::bail!("virtual checkout lacks an overlay source");
    };
    let (repo, managed) = match git::discover_source(source, default_branch.as_deref()) {
        Ok(source) => source,
        // Desired ownership lint also works before repository initialization.
        // Materialization still requires discovery before any target mutation.
        Err(error)
            if error
                .downcast_ref::<git2::Error>()
                .is_some_and(|error| error.code() == git2::ErrorCode::NotFound) =>
        {
            return Ok(());
        }
        Err(error) => return Err(error),
    };
    let protection = SourceProtection::new(&repo)?;
    let scope = entry.intent.checkout_scope();
    protection.validate_container(&entry.target, &scope.access)?;
    let mut paths = BTreeSet::new();
    let generated = record.and_then(|record| record.generated.as_ref());
    if scope.rendered.is_some() || generated.is_some() {
        if let Some(rendered) = &scope.rendered {
            paths.extend(rendered.keys().cloned());
        }
        if let Some(record) = record {
            paths.extend(
                record
                    .scope
                    .projection
                    .iter()
                    .flat_map(|paths| paths.iter())
                    .cloned(),
            );
        }
        if let Some(generated) = generated {
            // Persisted inventories retain deleted and interrupted destinations;
            // reporting projections may additionally contain source-only names.
            paths.extend(generated.sources.keys().cloned());
            paths.extend(
                generated
                    .pending_sources
                    .iter()
                    .flat_map(|paths| paths.keys())
                    .cloned(),
            );
            paths.extend(generated.conflicts.keys().cloned());
        }
    } else {
        collect_ordinary_paths(&repo, &managed, &scope, record, &mut paths)?;
    }
    if let Some(selection) = selection {
        paths.retain(|relative| {
            selection.matches(
                Some(&source.join(relative)),
                Some(&entry.target.join(relative)),
            )
        });
    }
    if record.is_none() && scope.rendered.is_none() {
        protection.validate_initial_paths(&entry.target, &paths, &scope.access, Some(&scope))
    } else {
        protection.validate_projected_paths(&entry.target, &paths, &scope.access, Some(&scope))
    }
}

fn collect_ordinary_paths(
    repo: &crate::materialize::virtual_checkout::source::Source,
    managed: &Path,
    scope: &CheckoutScope,
    record: Option<&VirtualCheckoutRecord>,
    paths: &mut BTreeSet<PathBuf>,
) -> Result<()> {
    if let Some(projection) = &scope.projection {
        paths.extend(
            projection
                .iter()
                .filter(|path| scope.owns_target(path))
                .cloned(),
        );
        // Singleton acquisition claims deliberately omit the unit's other
        // source leaves; rescanning HEAD would reject those as mapping holes.
        return Ok(());
    }
    for oid in [
        None,
        record
            .filter(|record| !record.base_oid.is_empty())
            .map(|record| record.base_oid.as_str()),
    ] {
        let tree = git::base_tree(repo, oid)?;
        paths.extend(git::scoped_entries(repo, &tree, managed, scope)?.into_keys());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use git2::Repository;

    use crate::target_fs::Access;

    use super::SourceProtection;

    #[rstest::rstest]
    #[case("home", false)]
    #[case("home/.dotfiles", false)]
    #[case("home/.dotfiles/untracked", false)]
    #[case("home/.dotfiles/.git/config", false)]
    #[case("home/.config/app/config", true)]
    fn destructive_paths_cannot_replace_source_containing_ancestors(
        #[case] relative: &str,
        #[case] allowed: bool,
    ) {
        let temp = tempfile::TempDir::new().unwrap();
        let repo = Repository::init(temp.path().join("home/.dotfiles")).unwrap();
        let protection = SourceProtection::new(&repo).unwrap();
        assert_eq!(
            protection
                .validate_paths(temp.path(), [&PathBuf::from(relative)], &Access::default())
                .is_ok(),
            allowed,
        );
        // The same home is valid as a shared, non-destructive container.
        protection
            .validate_container(&temp.path().join("home"), &Access::default())
            .unwrap();
    }

    #[test]
    fn file_to_directory_transitions_are_checked_without_requiring_existing_children() {
        let temp = tempfile::TempDir::new().unwrap();
        let repo = Repository::init(temp.path().join("home/.dotfiles")).unwrap();
        std::fs::write(temp.path().join("home/config"), "old leaf").unwrap();
        let protection = SourceProtection::new(&repo).unwrap();
        protection
            .validate_paths(
                &temp.path().join("home"),
                [&PathBuf::from("config/new/leaf")],
                &Access::default(),
            )
            .unwrap();
    }
}
