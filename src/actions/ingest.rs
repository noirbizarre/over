//! Symlink import preflight and declaration publication shared by add frontends.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Result, anyhow};

use crate::actions::symlink::{LinkType, SymlinkConfig};
use crate::exec::Context;
use crate::overlays::Overlay;

pub(crate) fn validate_symlink(overlay: &Overlay, path: &Path, ctx: &Context) -> Result<PathBuf> {
    let relative = overlay.resolve_mappings(ctx)?.logical_path_for(path)?;
    let source = overlay.root.join(&relative);
    let policy = crate::overlays::ignore::SourcePolicy::new(&ctx.repository.root, overlay)?;
    anyhow::ensure!(
        policy.includes(&source, path.is_dir()),
        "cannot ingest ignored content or control metadata '{}'",
        relative.display()
    );
    if path.is_dir() {
        policy.validate_directory_link(path, &source)?;
    }
    let desired = crate::desired::DesiredTree::build_own(ctx, overlay)?;
    anyhow::ensure!(
        !desired
            .entries()
            .iter()
            .any(|entry| entry.intent.is_virtual_checkout() && crate::stage::owns(entry, path)),
        "cannot stage a symlink in a virtual checkout"
    );
    Ok(relative)
}

pub(crate) fn referent(path: &Path) -> Result<PathBuf> {
    let target = fs::read_link(path)
        .map_err(|error| anyhow!("failed to read symlink {}: {error}", path.display()))?;
    let parent = path
        .parent()
        .ok_or_else(|| anyhow!("symlink has no parent"))?;
    // Moving the link text would reinterpret relative targets beside the overlay source.
    crate::overlays::mapping::absolute(&parent.join(target))
}

/// Where the declaration of an imported link is recorded.
pub(crate) fn symlink_config_path(overlay: &Overlay, relative: &Path) -> PathBuf {
    overlay
        .root
        .join(format!("{}.link.toml", relative.to_string_lossy()))
}

pub(crate) fn publish_symlink(
    overlay: &Overlay,
    relative: &Path,
    target: String,
) -> Result<PathBuf> {
    let path = symlink_config_path(overlay, relative);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let config = SymlinkConfig {
        target,
        r#type: LinkType::Soft,
    };
    let mut existing = None;
    let output = match fs::read_to_string(&path) {
        Ok(original) => {
            let before: serde_json::Value = toml::from_str(&original)?;
            let mut after = before.clone();
            // Sidecars may contain hand-written comments and unrelated declarations.
            for (key, value) in serde_json::to_value(&config)?
                .as_object()
                .ok_or_else(|| anyhow!("invalid symlink declaration"))?
            {
                after[key] = value.clone();
            }
            let output = crate::document_edit::reconcile(&path, &original, &before, &after)?;
            if output == original {
                return Ok(path);
            }
            existing = Some(original);
            output
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            toml::to_string_pretty(&config)?
        }
        Err(error) => return Err(error.into()),
    };
    crate::document_edit::publish(
        &path,
        existing.as_deref().map(str::as_bytes),
        output.as_bytes(),
    )?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn updating_a_symlink_sidecar_preserves_its_comments_and_layout() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("ov");
        fs::create_dir(&root).unwrap();
        let repository = crate::overlays::Repository::new(directory.path().to_owned());
        let overlay = Overlay::new(&repository, &root).unwrap();
        let path = root.join("link.link.toml");
        let original =
            "# hand-written declaration\r\ntype  = 'soft' # keep\r\ntarget = 'old' # destination";
        fs::write(&path, original).unwrap();
        publish_symlink(&overlay, Path::new("link"), "new".into()).unwrap();
        let expected = original.replace("'old'", "'new'");
        assert_eq!(fs::read_to_string(&path).unwrap(), expected);
        publish_symlink(&overlay, Path::new("link"), "new".into()).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), expected);
    }
}
