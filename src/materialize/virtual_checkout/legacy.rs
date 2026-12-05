//! Runtime observations and no-follow replacement of projected file symlinks.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context as _, Result, ensure};
use git2::Oid;

use crate::desired::{CheckoutScope, DesiredEntry, MaterializationIntent, Provenance};

use super::{git, state};

pub(crate) type Links = BTreeMap<PathBuf, Observation>;
pub(crate) type Unit = (String, PathBuf, PathBuf);

pub(crate) fn unit(entry: &DesiredEntry) -> Option<Unit> {
    let Provenance::Overlay { overlay, source } = &entry.provenance else {
        return None;
    };
    entry
        .intent
        .is_virtual_checkout()
        .then(|| (overlay.clone(), source.clone(), entry.target.clone()))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Observation {
    payload: PathBuf,
    exact: bool,
    committed: (Oid, i32),
    #[cfg(unix)]
    identity: unix::Identity,
}

pub(crate) fn attach(entry: &mut DesiredEntry) -> Result<()> {
    let MaterializationIntent::ScopedVirtualCheckout(scope) = &entry.intent else {
        return Ok(());
    };
    let Some(paths) = &scope.projection else {
        return Ok(());
    };
    if scope.rendered.is_some() || state::record_for_entry(entry)?.is_some() {
        return Ok(());
    }
    let Provenance::Overlay { source, .. } = &entry.provenance else {
        unreachable!();
    };
    let mut committed = None;
    let mut links = Links::new();
    'paths: for path in paths.iter().filter(|path| scope.owns_target(path)) {
        let destination = entry.target.join(path);
        let access = scope.access.child(path, false);
        // Leave structural conflicts to checkout classification. Never treat a link
        // below an obstructed parent as an independently replaceable leaf.
        let mut current = entry.target.clone();
        for component in std::iter::once(None).chain(path.components().map(Some)) {
            if let Some(component) = component {
                current.push(component);
            }
            let relative = current.strip_prefix(&entry.target)?;
            let leaf = current == destination;
            match scope
                .access
                .child(relative, !leaf)
                .fs
                .metadata(&current, false)
            {
                Ok(metadata) if leaf && metadata.is_symlink() => break,
                Ok(metadata) if !leaf && metadata.is_dir() => continue,
                Ok(_) => continue 'paths,
                Err(error) if crate::target_fs::is_not_found(&error) => continue 'paths,
                Err(error)
                    if error
                        .downcast_ref::<std::io::Error>()
                        .is_some_and(|error| error.kind() == std::io::ErrorKind::NotADirectory) =>
                {
                    continue 'paths;
                }
                Err(error) => return Err(error),
            }
        }
        if committed.is_none() {
            let (repo, managed) = git::discover_source(source)?;
            committed = Some(git::scoped_entries(
                &repo,
                &git::base_tree(&repo, None)?,
                &managed,
                scope,
            )?);
        }
        let Some(&version) = committed.as_ref().and_then(|entries| entries.get(path)) else {
            anyhow::bail!(
                "cannot migrate '{}': no owned committed file to install",
                destination.display()
            );
        };
        // A checkout scope is routed as a unit: its destination and source
        // roots already incorporate the mapping, and ordinary leaves keep their names.
        ensure!(
            !access.fs.is_privileged(),
            "legacy symlink migration does not support sudo targets"
        );
        links.insert(
            path.clone(),
            Observation::capture(&entry.target, &destination, &source.join(path), version)?,
        );
    }
    if links.is_empty() {
        return Ok(());
    }
    let mut scope = scope.clone();
    scope.legacy_links = Some(Arc::new(links));
    entry.intent = MaterializationIntent::ScopedVirtualCheckout(scope);
    Ok(())
}

pub(crate) fn observation<'a>(scope: &'a CheckoutScope, path: &Path) -> Option<&'a Observation> {
    scope.legacy_links.as_ref()?.get(path)
}

/// Compare across desired-state rebuilds, including newly discovered links.
pub(crate) fn observations(
    entries: &[DesiredEntry],
    participant: Option<&str>,
) -> BTreeMap<Unit, Arc<Links>> {
    entries
        .iter()
        .filter_map(|entry| {
            let unit = unit(entry)?;
            if participant.is_some_and(|name| name != unit.0) {
                return None;
            }
            let links = entry.intent.checkout_scope().legacy_links?;
            Some((unit, links))
        })
        .collect()
}

impl Observation {
    #[cfg(unix)]
    fn capture(root: &Path, path: &Path, expected: &Path, committed: (Oid, i32)) -> Result<Self> {
        let (identity, payload) = unix::Identity::capture(root, path)?;
        Ok(Self {
            exact: payload.as_os_str() == expected.as_os_str(),
            payload,
            committed,
            identity,
        })
    }

    #[cfg(not(unix))]
    fn capture(_: &Path, _: &Path, _: &Path, _: (Oid, i32)) -> Result<Self> {
        anyhow::bail!("legacy symlink migration is not supported on this platform");
    }

    pub(crate) fn is_exact(&self) -> bool {
        self.exact
    }

    #[cfg(unix)]
    pub(crate) fn verify(&self, root: &Path, path: &Path) -> Result<()> {
        self.identity
            .open_verified(root, &root.join(path), &self.payload)?;
        Ok(())
    }

    #[cfg(not(unix))]
    pub(crate) fn verify(&self, _: &Path, _: &Path) -> Result<()> {
        anyhow::bail!("legacy symlink migration is not supported on this platform");
    }

    pub(crate) fn verify_committed(&self, expected: Option<&(Oid, i32)>) -> Result<()> {
        ensure!(
            expected == Some(&self.committed),
            "committed payload for {} changed since migration planning",
            crate::ui::style::path(self.payload.display()).for_stderr()
        );
        Ok(())
    }

    pub(crate) fn report(
        &self,
        repo: &git2::Repository,
        logical: &Path,
        destination: &Path,
    ) -> Result<()> {
        if !self.exact {
            return crate::ui::info(format!(
                "Destination symlink {} (payload {}) is not an exact legacy link; replacing it installs the committed file and leaves its referent untouched",
                crate::ui::style::path(destination.display()),
                crate::ui::style::path(self.payload.display()),
            ));
        }
        let bytes = crate::crypt::policy::materialized_blob(repo, logical, self.committed.0)?;
        let difference = match self.payload.symlink_metadata() {
            Ok(metadata) if metadata.is_file() => {
                use std::io::Read;
                let mut options = std::fs::OpenOptions::new();
                options.read(true);
                #[cfg(unix)]
                {
                    use std::os::unix::fs::OpenOptionsExt;
                    options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
                }
                let mut file = options.open(&self.payload)?;
                ensure!(
                    file.metadata()?.is_file(),
                    "source changed type during migration preview"
                );
                let mut worktree = zeroize::Zeroizing::new(Vec::new());
                file.read_to_end(&mut worktree)?;
                let content = worktree.as_slice() != bytes.as_slice();
                #[cfg(unix)]
                let executable = {
                    use std::os::unix::fs::PermissionsExt;
                    (metadata.permissions().mode() & 0o111 != 0) != (self.committed.1 & 0o111 != 0)
                };
                #[cfg(not(unix))]
                let executable = false;
                match (content, executable) {
                    (true, true) => "source worktree differs in content and executable mode",
                    (true, false) => "source worktree content differs",
                    (false, true) => "source worktree executable mode differs",
                    (false, false) => "source worktree matches",
                }
            }
            Ok(_) => "source worktree type differs",
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                ) =>
            {
                "source worktree file is missing"
            }
            Err(error) => {
                return Err(error).with_context(|| {
                    format!(
                        "inspect migration source {}",
                        crate::ui::style::path(self.payload.display()).for_stderr()
                    )
                });
            }
        };
        crate::ui::info(format!(
            "Convert legacy symlink {} to committed file ({difference}; source will be left intact)",
            crate::ui::style::path(destination.display())
        ))?;
        Ok(())
    }
}

#[cfg(unix)]
pub(crate) use unix::Replacement;

#[cfg(unix)]
mod unix {
    use std::fs::File;
    use std::io::Write;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};

    use anyhow::{Context as _, Result, ensure};
    use rustix::fs::{
        AtFlags, FileType, Mode, OFlags, Stat, fstat, linkat, mkdirat, open, openat, readlinkat,
        renameat, statat, unlinkat,
    };
    use rustix::io::Errno;

    use super::Observation;

    const DIRECTORY: OFlags = OFlags::RDONLY
        .union(OFlags::DIRECTORY)
        .union(OFlags::NOFOLLOW)
        .union(OFlags::CLOEXEC);
    const NOFOLLOW: AtFlags = AtFlags::SYMLINK_NOFOLLOW;
    static NEXT_STAGE: AtomicU64 = AtomicU64::new(0);

    fn same_inode(a: &Stat, b: &Stat) -> bool {
        a.st_dev == b.st_dev && a.st_ino == b.st_ino
    }

    #[derive(Debug, Clone)]
    pub(super) struct Identity {
        location: PathBuf,
        parent: Stat,
        link: Stat,
    }

    impl PartialEq for Identity {
        fn eq(&self, other: &Self) -> bool {
            self.location == other.location
                && same_inode(&self.parent, &other.parent)
                && same_inode(&self.link, &other.link)
                && self.link.st_ctime == other.link.st_ctime
                && self.link.st_ctime_nsec == other.link.st_ctime_nsec
        }
    }
    impl Eq for Identity {}

    fn open_parent(root: &Path, path: &Path) -> Result<(PathBuf, File)> {
        let relative = path.strip_prefix(root)?;
        let mut dir = open(root, DIRECTORY, Mode::empty()).with_context(|| {
            format!(
                "legacy symlink migration requires a real checkout directory at '{}'",
                root.display()
            )
        })?;
        for component in relative
            .parent()
            .context("missing migration parent")?
            .components()
        {
            let std::path::Component::Normal(name) = component else {
                anyhow::bail!("invalid migration destination '{}'", path.display());
            };
            // Walk from the real checkout root without following any inner aliases.
            dir = openat(&dir, name, DIRECTORY, Mode::empty()).with_context(|| {
                format!(
                    "refusing a symlink or non-directory ancestor of legacy target '{}'",
                    path.display()
                )
            })?;
        }
        let location = crate::overlays::mapping::location(path)?;
        ensure!(
            same_inode(
                &fstat(&dir)?,
                &rustix::fs::stat(location.parent().context("missing resolved parent")?)?
            ),
            "migration parent changed while opening '{}'",
            path.display()
        );
        Ok((location, dir.into()))
    }

    fn inspect_link(dir: &File, name: &Path, payload: &Path) -> Result<Stat> {
        let before = statat(dir, name, NOFOLLOW)?;
        ensure!(
            FileType::from_raw_mode(before.st_mode).is_symlink(),
            "migration target is no longer a symlink"
        );
        ensure!(
            readlinkat(dir, name, Vec::new())?.to_bytes() == payload.as_os_str().as_encoded_bytes(),
            "migration link payload changed"
        );
        let after = statat(dir, name, NOFOLLOW)?;
        ensure!(
            same_inode(&before, &after)
                && before.st_ctime == after.st_ctime
                && before.st_ctime_nsec == after.st_ctime_nsec,
            "migration link changed during inspection"
        );
        Ok(after)
    }

    impl Identity {
        pub(super) fn capture(root: &Path, path: &Path) -> Result<(Self, PathBuf)> {
            use std::os::unix::ffi::OsStrExt;

            let (location, dir) = open_parent(root, path)?;
            let name = Path::new(path.file_name().context("missing migration filename")?);
            let payload = readlinkat(&dir, name, Vec::new())?;
            let payload = PathBuf::from(std::ffi::OsStr::from_bytes(payload.to_bytes()));
            let identity = Self {
                location,
                parent: fstat(&dir)?,
                link: inspect_link(&dir, name, &payload)?,
            };
            Ok((identity, payload))
        }

        pub(super) fn open_verified(
            &self,
            root: &Path,
            path: &Path,
            payload: &Path,
        ) -> Result<File> {
            let verify = || -> Result<File> {
                let (location, dir) = open_parent(root, path)?;
                let link = inspect_link(
                    &dir,
                    Path::new(path.file_name().context("missing migration filename")?),
                    payload,
                )?;
                ensure!(
                    *self
                        == (Self {
                            location,
                            parent: fstat(&dir)?,
                            link
                        }),
                    "parent or link identity differs from planning"
                );
                Ok(dir)
            };
            verify().with_context(|| {
                format!("legacy symlink '{}' changed since planning", path.display())
            })
        }
    }

    pub(crate) struct Replacement {
        root: PathBuf,
        relative: PathBuf,
        observed: Observation,
        parent: File,
        stage: File,
        stage_name: PathBuf,
        installed: bool,
        backed_up: bool,
        retain: bool,
    }

    impl Replacement {
        pub(crate) fn prepare(
            root: &Path,
            relative: &Path,
            observed: &Observation,
            bytes: &[u8],
            mode: i32,
        ) -> Result<Self> {
            let parent =
                observed
                    .identity
                    .open_verified(root, &root.join(relative), &observed.payload)?;
            let stage_name = loop {
                let name = PathBuf::from(format!(
                    ".over-legacy-{}-{}",
                    std::process::id(),
                    NEXT_STAGE.fetch_add(1, Ordering::Relaxed)
                ));
                match mkdirat(&parent, &name, Mode::from_raw_mode(0o700)) {
                    Ok(()) => break name,
                    Err(Errno::EXIST) => continue,
                    Err(error) => return Err(error.into()),
                }
            };
            let stage = openat(&parent, &stage_name, DIRECTORY, Mode::empty())?.into();
            let result = Self {
                root: root.into(),
                relative: relative.into(),
                observed: observed.clone(),
                parent,
                stage,
                stage_name,
                installed: false,
                backed_up: false,
                retain: false,
            };
            let mut file: File = openat(
                &result.stage,
                "new",
                OFlags::RDWR | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC,
                Mode::RUSR | Mode::WUSR,
            )?
            .into();
            file.write_all(bytes)?;
            rustix::fs::fchmod(
                &file,
                Mode::from_raw_mode(if mode & 0o111 == 0 { 0o644 } else { 0o755 }),
            )?;
            Ok(result)
        }

        pub(crate) fn apply(&mut self) -> Result<()> {
            self.apply_with(|| Ok(()))
        }

        fn apply_with(&mut self, after_backup: impl FnOnce() -> Result<()>) -> Result<()> {
            let path = self.root.join(&self.relative);
            let name = self
                .relative
                .file_name()
                .context("missing migration filename")?;
            self.observed
                .identity
                .open_verified(&self.root, &path, &self.observed.payload)?;
            renameat(&self.parent, name, &self.stage, "old")?;
            self.backed_up = true;
            // Rename changes ctime; the moved inode and its payload must still match.
            ensure!(
                same_inode(
                    &self.observed.identity.link,
                    &inspect_link(&self.stage, Path::new("old"), &self.observed.payload)?
                ),
                "legacy link changed during replacement"
            );
            after_backup()?;
            // linkat without AT_SYMLINK_FOLLOW never dereferences either leaf and fails on EEXIST.
            linkat(&self.stage, "new", &self.parent, name, AtFlags::empty())?;
            self.installed = true;
            Ok(())
        }

        pub(crate) fn verify_installed(&self) -> Result<()> {
            let path = self.root.join(&self.relative);
            let (location, parent) = open_parent(&self.root, &path)?;
            let name = path.file_name().context("missing migration filename")?;
            // Do not finalize ownership or apply metadata to a substituted leaf.
            ensure!(
                location == self.observed.identity.location
                    && same_inode(&fstat(&parent)?, &self.observed.identity.parent)
                    && same_inode(
                        &statat(&parent, name, NOFOLLOW)?,
                        &statat(&self.stage, "new", NOFOLLOW)?
                    ),
                "migration destination '{}' changed after publication",
                path.display()
            );
            Ok(())
        }

        pub(crate) fn rollback(&mut self) -> Result<()> {
            if !self.backed_up {
                return Ok(());
            }
            let name = self
                .relative
                .file_name()
                .context("missing migration filename")?;
            let restore = || -> Result<()> {
                if self.installed {
                    match statat(&self.parent, name, NOFOLLOW) {
                        Ok(found) => {
                            let installed = statat(&self.stage, "new", NOFOLLOW)?;
                            ensure!(
                                same_inode(&found, &installed),
                                "migration destination is occupied by a new entry"
                            );
                            renameat(&self.parent, name, &self.stage, "undo")?;
                            if !same_inode(&statat(&self.stage, "undo", NOFOLLOW)?, &installed) {
                                // Preserve a raced-in entry rather than unlinking whatever was moved.
                                linkat(&self.stage, "undo", &self.parent, name, AtFlags::empty())?;
                                unlinkat(&self.stage, "undo", AtFlags::empty())?;
                                anyhow::bail!("migration destination changed during rollback");
                            }
                        }
                        Err(Errno::NOENT) => {}
                        Err(error) => return Err(error.into()),
                    }
                }
                linkat(&self.stage, "old", &self.parent, name, AtFlags::empty())?;
                Ok(())
            };
            if let Err(error) = restore() {
                self.retain = true;
                return Err(error).with_context(|| {
                    format!(
                        "legacy migration backup retained in '{}'",
                        self.observed
                            .identity
                            .location
                            .with_file_name(&self.stage_name)
                            .display()
                    )
                });
            }
            self.backed_up = false;
            Ok(())
        }
    }

    impl Drop for Replacement {
        fn drop(&mut self) {
            if self.retain {
                return;
            }
            for name in ["new", "old", "undo"] {
                let _ = unlinkat(&self.stage, name, AtFlags::empty());
            }
            // Avoid removing a substituted staging directory.
            if let (Ok(actual), Ok(expected)) = (
                statat(&self.parent, &self.stage_name, NOFOLLOW),
                fstat(&self.stage),
            ) && same_inode(&actual, &expected)
            {
                let _ = unlinkat(&self.parent, &self.stage_name, AtFlags::REMOVEDIR);
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::{Observation, Replacement};
        use std::fs;
        use std::os::unix::fs::symlink;
        use std::path::Path;

        fn prepare(root: &Path) -> Replacement {
            fs::create_dir(root.join("nested")).unwrap();
            fs::write(root.join("source"), "source").unwrap();
            let path = Path::new("nested/target");
            let payload = root.join("source");
            symlink(&payload, root.join(path)).unwrap();
            let observation = Observation::capture(
                root,
                &root.join(path),
                &payload,
                (git2::Oid::ZERO_SHA1, 0o100644),
            )
            .unwrap();
            Replacement::prepare(root, path, &observation, b"committed", 0o100644).unwrap()
        }

        #[test]
        fn a_recreated_link_with_the_same_payload_is_refused() {
            let root = tempfile::tempdir().unwrap();
            let mut replacement = prepare(root.path());
            let path = root.path().join("nested/target");
            let payload = fs::read_link(&path).unwrap();
            fs::rename(&path, root.path().join("original")).unwrap();
            symlink(&payload, &path).unwrap();
            assert!(replacement.apply().is_err());
            assert_eq!(fs::read_link(path).unwrap(), payload);
            assert_eq!(fs::read_to_string(payload).unwrap(), "source");
        }

        #[test]
        fn moving_the_same_link_to_a_replacement_parent_is_refused() {
            let root = tempfile::tempdir().unwrap();
            let mut replacement = prepare(root.path());
            fs::rename(root.path().join("nested"), root.path().join("moved")).unwrap();
            fs::create_dir(root.path().join("nested")).unwrap();
            let path = root.path().join("nested/target");
            fs::rename(root.path().join("moved/target"), &path).unwrap();
            assert!(replacement.apply().is_err());
            assert!(path.is_symlink());
        }

        #[test]
        fn a_late_occupant_is_preserved_and_the_original_link_is_retained() {
            let root = tempfile::tempdir().unwrap();
            let mut replacement = prepare(root.path());
            let path = root.path().join("nested/target");
            let payload = fs::read_link(&path).unwrap();
            assert!(
                replacement
                    .apply_with(|| Ok(fs::write(&path, "late arrival")?))
                    .is_err()
            );
            let backup = root.path().join("nested").join(&replacement.stage_name);
            assert!(
                replacement
                    .rollback()
                    .unwrap_err()
                    .to_string()
                    .contains("backup retained")
            );
            drop(replacement);
            assert_eq!(fs::read_to_string(path).unwrap(), "late arrival");
            assert_eq!(fs::read_link(backup.join("old")).unwrap(), payload);
            assert_eq!(fs::read_to_string(payload).unwrap(), "source");
        }

        #[test]
        fn rollback_restores_the_original_link_after_publication() {
            let root = tempfile::tempdir().unwrap();
            let mut replacement = prepare(root.path());
            let path = root.path().join("nested/target");
            let payload = fs::read_link(&path).unwrap();
            replacement.apply().unwrap();
            assert_eq!(fs::read_to_string(&path).unwrap(), "committed");
            replacement.rollback().unwrap();
            drop(replacement);
            assert_eq!(fs::read_link(path).unwrap(), payload);
            assert_eq!(fs::read_to_string(payload).unwrap(), "source");
        }
    }
}
