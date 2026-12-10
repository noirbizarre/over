//! Reconstructible artifacts for generated symlink-mode files.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{Result, ensure};
use async_trait::async_trait;

use crate::desired::{DesiredEntry, MaterializationIntent};
use crate::exec::Ctx;
use crate::plan::{ActualState, Operation, PlanStep, actual};

use super::Materializer;

pub struct RenderedMaterializer;

pub(crate) fn artifact(file: &crate::desired::content::RenderedFile) -> Result<PathBuf> {
    Ok(crate::xdg::XdgDirs::new()?
        .state_dir()
        .join("rendered")
        .join(&file.identity))
}

#[derive(serde::Serialize, serde::Deserialize)]
struct Association {
    target: PathBuf,
    source: PathBuf,
    artifact: PathBuf,
}

fn association_path(entry: &DesiredEntry) -> Result<PathBuf> {
    let target = serde_json::to_vec(&entry.target)?;
    let key = git2::Oid::hash_object(git2::ObjectType::Blob, &target)?;
    Ok(crate::xdg::XdgDirs::new()?
        .state_dir()
        .join("rendered-associations")
        .join(key.to_string()))
}

fn previously_managed(entry: &DesiredEntry, source: &Path, points_to: &Path) -> Result<bool> {
    let bytes = match fs::read(association_path(entry)?) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error.into()),
    };
    let association: Association = serde_json::from_slice(&bytes)?;
    Ok(association.target == entry.target
        && association.source == source
        && association.artifact == points_to)
}

fn record_association(entry: &DesiredEntry, source: &Path, artifact: &Path) -> Result<()> {
    let association = Association {
        target: entry.target.clone(),
        source: source.to_path_buf(),
        artifact: artifact.to_path_buf(),
    };
    atomic_write(
        &association_path(entry)?,
        &serde_json::to_vec(&association)?,
        0o600,
    )
}

fn artifact_matches(
    path: &Path,
    file: &crate::desired::content::RenderedFile,
    _permissions: Option<crate::overlays::FileMode>,
) -> Result<bool> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error.into()),
    };
    if !metadata.is_file() || metadata.is_symlink() {
        return Ok(false);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let desired = _permissions.map_or(0o600 | (file.mode as u32 & 0o111), |mode| mode.bits());
        if metadata.permissions().mode() & 0o7777 != desired & 0o7777 {
            return Ok(false);
        }
    }
    Ok(fs::read(path)? == file.bytes.as_ref())
}

pub(crate) fn atomic_write(path: &Path, bytes: &[u8], _mode: u32) -> Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| anyhow::anyhow!("output has no parent"))?;
    fs::create_dir_all(parent)?;
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    temporary.write_all(bytes)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        temporary
            .as_file()
            // Set special bits after writing: writes can clear set-id bits.
            .set_permissions(fs::Permissions::from_mode(_mode & 0o7777))?;
    }
    temporary.as_file().sync_all()?;
    temporary.persist(path).map_err(|error| error.error)?;
    Ok(())
}

#[async_trait(?Send)]
impl Materializer for RenderedMaterializer {
    fn handles(&self, intent: &MaterializationIntent) -> bool {
        matches!(intent, MaterializationIntent::RenderedFile(_))
    }

    fn classify(&self, entry: &DesiredEntry) -> Result<Operation> {
        let MaterializationIntent::RenderedFile(file) = &entry.intent else {
            unreachable!("this materializer is only selected for RenderedFile entries")
        };
        let path = artifact(file)?;
        Ok(
            match actual::inspect_with(&entry.target, &entry.access.fs)? {
                ActualState::Missing => Operation::Create,
                ActualState::Symlink { points_to } if points_to == path => {
                    if artifact_matches(&path, file, entry.permissions)? {
                        Operation::Noop
                    } else {
                        Operation::Create
                    }
                }
                ActualState::Symlink { points_to }
                    if previously_managed(entry, &file.source, &points_to)? =>
                {
                    Operation::Create
                }
                current => Operation::Conflict { current },
            },
        )
    }

    async fn materialize(&self, ctx: Ctx, step: &PlanStep) -> Result<()> {
        if ctx.dry_run {
            return Ok(());
        }
        let entry = step.entry.clone();
        tokio::task::spawn_blocking(move || -> Result<()> {
            let MaterializationIntent::RenderedFile(file) = &entry.intent else { unreachable!("this materializer is only selected for RenderedFile entries") };
            let path = artifact(file)?;
            crate::desired::content::validate_destination(file, &entry.target, &entry.access.fs)?;
            let actual = actual::inspect_with(&entry.target, &entry.access.fs)?;
            let managed_link = match &actual {
                ActualState::Symlink { points_to } => points_to == &path || previously_managed(&entry, &file.source, points_to)?,
                _ => false,
            };
            ensure!(matches!(actual, ActualState::Missing) || managed_link || ctx.force, "rendered destination '{}' conflicts with source template '{}'; move it aside or use --force", entry.target.display(), file.source.display());
            ensure!(!matches!(actual, ActualState::Directory), "rendered destination is a directory; move it aside");
            if !artifact_matches(&path, file, entry.permissions)? {
                atomic_write(&path, &file.bytes, entry.permissions.map_or(0o600 | (file.mode as u32 & 0o111), |mode| mode.bits()))?;
            }
            if let Some(parent) = entry.target.parent() { entry.access.fs.create_dir_all(parent)?; }
            let guard = super::disposal::PathGuard::capture_with(&entry.target, &entry.access.fs)?;
            guard.verify()?;
            if !matches!(actual, ActualState::Missing) { entry.access.fs.remove_file(&entry.target)?; }
            entry.access.fs.symlink(&path, &entry.target)?;
            record_association(&entry, &file.source, &path)?;
            Ok(())
        }).await??;
        Ok(())
    }
}
