//! Discovery shared by the `*.link.*` and `*.partial.*` declaration files.

use std::collections::BTreeMap;
use std::collections::btree_map::Entry;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, anyhow};
use noyalib::compat::serde_yaml as serde_yml;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer};
use walkdir::WalkDir;

/// One declaration, with the file it was read from so diagnostics name the right one.
pub(crate) struct Sidecar<C> {
    /// Overlay-relative path without the `.<kind>.<extension>` suffix.
    pub name: String,
    pub path: PathBuf,
    pub config: C,
}

/// Read every `*.<kind>.{toml,yaml,yml}` declaration under `overlay_root`,
/// sorted by name.
///
/// `skipped` names why a declaration has no useful effect; it is warned about
/// and left out. TOML wins over either YAML extension, with a warning. Between
/// `.yaml` and `.yml` the first one met wins; traversal order is unspecified.
pub(crate) fn discover<C: DeserializeOwned + 'static>(
    overlay_root: &Path,
    policy: Option<&crate::overlays::ignore::SourcePolicy>,
    kind: &str,
    skipped: impl Fn(&C) -> Option<&'static str>,
) -> Result<Vec<Sidecar<C>>> {
    let paths = if let Some(policy) = policy {
        policy.files().to_vec()
    } else {
        WalkDir::new(overlay_root)
            .into_iter()
            .map(|entry| entry.map(walkdir::DirEntry::into_path))
            .collect::<std::result::Result<Vec<_>, _>>()
            .with_context(|| format!("failed to read overlay {}", overlay_root.display()))?
    };
    let suffixes = ["toml", "yaml", "yml"].map(|extension| format!(".{kind}.{extension}"));

    let mut found = BTreeMap::<String, Sidecar<C>>::new();
    for path in paths {
        let rel = path.strip_prefix(overlay_root)?;
        // Normalize to `/` so names are portable identifiers that don't leak the
        // platform's native path separator (`\` on Windows).
        let rel_str = rel.to_string_lossy().replace('\\', "/");
        let Some(name) = suffixes
            .iter()
            .find_map(|suffix| rel_str.strip_suffix(suffix.as_str()))
        else {
            continue;
        };
        let name = name.to_owned();
        let toml = rel_str.ends_with(".toml");
        let config: C = parse(&path, rel, toml, kind)?;
        if let Some(reason) = skipped(&config) {
            tracing::warn!(
                name = %name,
                path = %rel.display(),
                "{reason} in {kind} config, skipping",
            );
            continue;
        }

        match found.entry(name) {
            Entry::Vacant(slot) => {
                let name = slot.key().clone();
                slot.insert(Sidecar { name, path, config });
            }
            Entry::Occupied(mut slot) => {
                tracing::warn!(
                    name = %slot.key(),
                    first = %slot.get().path.display(),
                    second = %path.display(),
                    "both TOML and YAML {kind} configs exist; TOML takes precedence",
                );
                if toml {
                    let sidecar = slot.get_mut();
                    sidecar.path = path;
                    sidecar.config = config;
                }
            }
        }
    }
    Ok(found.into_values().collect())
}

/// Parse one declaration. Unknown keys stay permitted, but are warned about with
/// their source so that a misspelling is actionable.
fn parse<C: DeserializeOwned + 'static>(
    path: &Path,
    rel: &Path,
    toml: bool,
    kind: &str,
) -> Result<C> {
    /// Deserializing through the compatibility parser keeps scalar typing and
    /// duplicate-field handling identical to ordinary typed YAML parsing,
    /// including source locations.
    struct WithUnknownFields<C>(C, Vec<String>);
    impl<'de, C: Deserialize<'de>> Deserialize<'de> for WithUnknownFields<C> {
        fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
            let mut unknown = Vec::new();
            let config = serde_ignored::deserialize(deserializer, |field| {
                unknown.push(field.to_string());
            })?;
            Ok(Self(config, unknown))
        }
    }

    let content = fs::read_to_string(path)
        .with_context(|| format!("failed to read {kind} config: {}", rel.display()))?;
    let warn_unknown = |field: String| {
        tracing::warn!(
            "{}: unknown key `{field}` ignored; check spelling and supported attributes",
            path.display()
        );
    };
    if toml {
        toml::de::Deserializer::parse(&content)
            .and_then(|deserializer| {
                serde_ignored::deserialize(deserializer, |field| warn_unknown(field.to_string()))
            })
            .map_err(|error| anyhow!(error))
    } else {
        serde_yml::from_str::<WithUnknownFields<C>>(&content)
            .map(|WithUnknownFields(config, unknown)| {
                unknown.into_iter().for_each(warn_unknown);
                config
            })
            .map_err(|error| anyhow!(error))
    }
    .with_context(|| format!("failed to parse {}", rel.display()))
}
