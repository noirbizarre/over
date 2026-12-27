use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use config::{Config, File, Source, ValueKind};
use globset::GlobBuilder;
use serde::{Deserialize, Serialize};
use walkdir::WalkDir;

use anyhow::{Context as _, Result, bail};

use super::discovery::resolve_declared_dirs;
use super::overlay::Overlay;
use super::{BASENAME, EXTENSIONS, Format, GLOB_PATTERN};
use crate::exec;

type SharedCache<T> = Arc<Mutex<BTreeMap<PathBuf, T>>>;

/// Manage all overlays
#[derive(Debug, Default, Serialize, Deserialize, Clone)]
pub struct Repository {
    /// Repository root directory
    pub root: PathBuf,
    // Warning attribution is shared independently of the optional read-only load cache.
    #[serde(skip)]
    pub(crate) warnings: super::schema::Reporter,
    // Opt-in snapshots belong to one read-only command, never to mutable library consumers.
    #[serde(skip)]
    loaded: Option<SharedCache<Overlay>>,
    #[serde(skip)]
    policies: Option<SharedCache<Arc<super::ignore::SourcePolicy>>>,
}

impl std::fmt::Display for Repository {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Display::fmt(&self.root.display(), f)
    }
}

impl Repository {
    pub fn new(root: PathBuf) -> Self {
        Self {
            root,
            warnings: super::schema::Reporter::default(),
            loaded: None,
            policies: None,
        }
    }

    pub(crate) fn collecting_warnings(&self) -> Self {
        Self {
            root: self.root.clone(),
            warnings: super::schema::Reporter::collecting(),
            loaded: self.loaded.clone(),
            policies: self.policies.clone(),
        }
    }

    pub(crate) fn scoped_loading(mut self) -> Self {
        self.loaded = Some(Arc::new(Mutex::new(BTreeMap::new())));
        self.policies = Some(Arc::new(Mutex::new(BTreeMap::new())));
        self
    }

    pub(crate) fn source_policy(
        &self,
        overlay: &Overlay,
    ) -> Result<Arc<super::ignore::SourcePolicy>> {
        if let Some(cache) = &self.policies
            && let Some(policy) = crate::utils::lock_ignoring_poison(cache).get(&overlay.root)
        {
            return Ok(policy.clone());
        }
        let policy = Arc::new(super::ignore::SourcePolicy::new(&self.root, overlay)?);
        if let Some(cache) = &self.policies {
            crate::utils::lock_ignoring_poison(cache).insert(overlay.root.clone(), policy.clone());
        }
        Ok(policy)
    }

    /// Read the literal canonical Git remote from the root descriptor only.
    pub fn canonical_repository(&self) -> Result<Option<String>> {
        let mut remote = self.root_config()?.repository;
        if let Some(remote) = &mut remote {
            super::paths::resolve_remote(remote, &super::mapping::absolute(&self.root)?);
        }
        Ok(remote)
    }

    pub fn hooks(&self) -> Result<crate::hooks::Hooks> {
        Ok(self.root_config()?.hooks)
    }

    /// Read source-repository remote policy without inheriting overlay descriptors.
    pub fn sync_config(&self) -> Result<SyncConfig> {
        Ok(self.root_config()?.sync)
    }

    /// Discover a single root descriptor without mistaking broken paths for absence.
    pub fn root_descriptor(&self) -> Result<Option<PathBuf>> {
        Self::descriptor_in(&self.root, "root")
    }

    /// Locate an overlay's own descriptor or choose a new path in the preferred format.
    pub fn editable_overlay_descriptor(&self, name: &str) -> Result<PathBuf> {
        let directory = self.overlay_directory(name)?;
        if let Some(descriptor) = Self::descriptor_in(&directory, "overlay")? {
            return Ok(descriptor);
        }
        // Only new files need format policy; malformed existing descriptors remain repairable.
        let format = self.preferred_format().unwrap_or_default();
        Ok(directory.join(format!("{BASENAME}.{}", format.extension())))
    }

    pub(crate) fn descriptor_in(
        directory: &std::path::Path,
        scope: &str,
    ) -> Result<Option<PathBuf>> {
        let mut descriptors = Vec::new();
        for ext in EXTENSIONS {
            let path = directory.join(format!("{BASENAME}.{ext}"));
            match fs::symlink_metadata(&path) {
                Ok(_) => {
                    // Follow valid descriptor links, but never offer to replace a dangling one.
                    if !fs::metadata(&path)
                        .with_context(|| format!("failed to inspect {}", path.display()))?
                        .is_file()
                    {
                        bail!("{scope} descriptor {} must be a file", path.display());
                    }
                    descriptors.push(path);
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => {
                    return Err(error)
                        .with_context(|| format!("failed to inspect {}", path.display()));
                }
            }
        }
        if descriptors.len() > 1 {
            bail!(
                "expected exactly one {scope} over.toml, over.yaml or over.yml in {} (found {})",
                directory.display(),
                descriptors.len()
            );
        }
        Ok(descriptors.pop())
    }

    /// Bootstrap hooks require an explicit root descriptor, unlike overlay discovery.
    pub fn validate_initialization(&self) -> Result<Option<String>> {
        if self.root_descriptor()?.is_none() {
            bail!(
                "expected exactly one root over.toml, over.yaml or over.yml in {} (found 0)",
                self.root.display()
            );
        }
        let canonical = self.canonical_repository()?;
        // Validate inherited schema without rendering templates or resolving host data.
        Overlay::new(self, &self.root)?;
        Ok(canonical)
    }

    /// The `branch` of the root descriptor, for commands outside any overlay.
    pub(crate) fn default_branch(&self) -> Result<Option<String>> {
        Ok(Overlay::new(self, &self.root)?.branch)
    }

    /// Returns a list of all overlays in the repository.
    /// Badly formatted overlay files are skipped with a warning.
    pub fn overlays(&self) -> Result<Vec<Overlay>> {
        self.discover_overlays(false)?
            .into_iter()
            .collect::<Result<Vec<_>>>()
    }

    /// Inspection must not mistake skipped invalid overlays for a healthy selection.
    pub fn inspect_overlays(&self) -> Result<Vec<Result<Overlay>>> {
        self.discover_overlays(true)
    }

    fn discover_overlays(&self, strict: bool) -> Result<Vec<Result<Overlay>>> {
        let dirs = self.overlay_dirs(strict)?;
        let mut overlays = Vec::new();
        for dir in dirs {
            match self
                .get(&dir.strip_prefix(&self.root)?.to_string_lossy())
                .with_context(|| format!("failed to load overlay at {}", dir.display()))
            {
                Ok(overlay) => overlays.push(Ok(overlay)),
                Err(e) if strict => overlays.push(Err(e)),
                Err(e) => {
                    // Diagnostic callers already retain the parse error in lint's report.
                    if !self.warnings.is_collecting() {
                        tracing::warn!("skipping badly formatted overlay {}: {}", dir.display(), e,);
                    }
                }
            }
        }
        Ok(overlays)
    }

    /// Preserve discovered locations so selection can report a broken contextual descriptor.
    pub(crate) fn overlay_dirs(&self, strict: bool) -> Result<Vec<PathBuf>> {
        let glob = GlobBuilder::new(&GLOB_PATTERN)
            .literal_separator(true)
            .build()?
            .compile_matcher();

        let entries = WalkDir::new(&self.root)
            .into_iter()
            // Administration can contain whole worktrees; filtering afterward still walks them.
            .filter_entry(|entry| {
                entry.depth() == 0 || (entry.file_name() != ".git" && entry.file_name() != ".over")
            })
            .filter_map(|entry| match entry {
                Ok(entry) => Some(Ok(entry)),
                Err(error) if strict => Some(Err(error)),
                Err(_) => None,
            })
            .collect::<std::result::Result<Vec<_>, _>>()?;
        let mut dirs: Vec<PathBuf> = entries
            .into_iter()
            .filter(|e| {
                e.path()
                    .strip_prefix(&self.root)
                    .ok()
                    .is_some_and(|rel| glob.is_match(rel))
            })
            .filter_map(|e| e.path().parent().map(|p| p.to_path_buf()))
            .collect();

        // Union with root-declared `overlays:` directories (#113/#127) —
        // dedup by resolved path since a directory can be found by both
        // mechanisms (e.g. a root-declared dir that also has its own
        // descriptor).
        dirs.extend(if strict {
            resolve_declared_dirs(
                &self.root,
                &self.root_config()?.overlays.unwrap_or_default(),
                &self.warnings,
            )
        } else {
            self.declared_overlay_dirs()
        });
        dirs.sort();
        dirs.retain(|path| !path.starts_with(self.root.join(".over")));
        dirs.dedup();

        // Keep discovery's leaf policy without discarding locations whose descriptor is broken.
        Ok(dirs
            .iter()
            .enumerate()
            .filter(|(idx, dir)| !matches!(dirs.get(idx + 1), Some(next) if next.starts_with(dir)))
            .map(|(_, dir)| dir.clone())
            .collect())
    }

    /// Obtain the same identity as a loaded overlay without reading its descriptor.
    pub(crate) fn canonical_name(&self, name: &str) -> Result<String> {
        let root = super::mapping::lexical(&self.root.join(name));
        self.ensure_not_administration(&root)?;
        Ok(root
            .strip_prefix(&self.root)?
            .to_str()
            .context("overlay name is not valid UTF-8")?
            .replace('\\', "/"))
    }

    /// Neither Over's nor Git's own directories can be named as overlays.
    fn ensure_not_administration(&self, directory: &std::path::Path) -> Result<()> {
        anyhow::ensure!(
            !directory.starts_with(self.root.join(".over")),
            ".over is reserved repository administration"
        );
        anyhow::ensure!(
            !directory
                .strip_prefix(&self.root)
                .is_ok_and(super::ignore::is_git_administration),
            ".git is Git administration, not an overlay"
        );
        Ok(())
    }

    fn overlay_directory(&self, name: &str) -> Result<PathBuf> {
        let root = self.root.join(name);
        let root = super::mapping::lexical(&root);
        anyhow::ensure!(
            root.starts_with(&self.root),
            "overlay {} is outside repository {}",
            crate::ui::style::overlay(name).for_stderr(),
            crate::ui::style::repository(self.root.display()).for_stderr()
        );
        self.ensure_not_administration(&root)?;
        if !root.exists() {
            return Err(crate::ui::log::MissingOverlay {
                name: name.to_owned(),
                directory: root,
            }
            .into());
        }
        anyhow::ensure!(
            root.is_dir(),
            "overlay {} must be a directory",
            crate::ui::style::overlay(name).for_stderr()
        );
        Ok(root)
    }

    /// Get an overlay by its name/relative path
    pub fn get(&self, name: &str) -> Result<Overlay> {
        let root = self.overlay_directory(name)?;
        if let Some(cache) = &self.loaded
            && let Some(overlay) = crate::utils::lock_ignoring_poison(cache).get(&root)
        {
            return Ok(overlay.clone());
        }
        let overlay = Overlay::new(self, &root).with_context(|| {
            format!(
                "failed to load overlay {}",
                crate::ui::style::overlay(name).for_stderr()
            )
        })?;
        if let Some(cache) = &self.loaded {
            crate::utils::lock_ignoring_poison(cache).insert(root, overlay.clone());
        }
        Ok(overlay)
    }

    /// Load the preferred overlay descriptor format from the root config.
    ///
    /// Reads `format` from the repository root `over.{toml,yaml,yml}`.
    /// Returns `None` when no root config exists, the field is absent, or
    /// the root config fails to parse (logged as a warning — this method
    /// has no `Result` to propagate a hard failure through; contrast with
    /// `host_overlay()`, which does hard-fail on the same condition).
    pub fn preferred_format(&self) -> Option<Format> {
        match self.root_config() {
            Ok(config) => config.format,
            Err(e) => {
                if !self.warnings.is_collecting() {
                    tracing::warn!("ignoring unreadable repository root config: {e:#}");
                }
                None
            }
        }
    }

    /// Directories declared via the repository root's `overlays:` key
    /// (#113/#127), resolved to concrete filesystem paths. Public so
    /// `over lint`'s own discovery (`lint::discover_overlay_dirs`) can
    /// union the same set instead of re-deriving it.
    ///
    /// A root config that fails to parse is treated as declaring nothing
    /// (logged as a warning) rather than propagated — see
    /// `preferred_format()` for why this method can't hard-fail.
    pub fn declared_overlay_dirs(&self) -> Vec<PathBuf> {
        let declarations = match self.root_config() {
            Ok(config) => config.overlays.unwrap_or_default(),
            Err(e) => {
                if !self.warnings.is_collecting() {
                    tracing::warn!("ignoring unreadable repository root config: {e:#}");
                }
                Vec::new()
            }
        };
        resolve_declared_dirs(&self.root, &declarations, &self.warnings)
    }

    /// Resolve the repository root's configured `host_overlay`, if any
    /// (#113/#128), rendering it as a template against `ctx` — the same
    /// `exec::Context` used for `target` (see `Overlay::resolve_target`),
    /// so `{{ machine.hostname }}` etc. can select a machine-specific
    /// overlay — then validating the rendered name actually exists.
    ///
    /// `Ok(None)` means no `host_overlay` is configured: silent,
    /// matching `preferred_format()`'s absent-means-opt-out contract.
    /// `Err` means the root config is configured but broken — either the
    /// file itself fails to parse, or `host_overlay` names an overlay
    /// that doesn't exist, or fails to render: a misconfigured host
    /// must never silently fall through to another selection method
    /// (never silence errors, AGENTS.md).
    pub fn host_overlay(&self, ctx: &exec::Context) -> Result<Option<Overlay>> {
        let Some(raw) = self.root_config()?.host_overlay else {
            return Ok(None);
        };
        // Host selection must not depend on the host scope it is about to establish.
        let base = exec::Context {
            overlay: None,
            current_target: None,
            data: super::DataMap::new(),
            host: super::DataMap::new(),
            data_prepared: false,
            ..ctx.without_target().as_ref().clone()
        };
        let state = exec::templates::TemplateContext::new(&base)?;
        let name = exec::templates::render_path(&raw, &state)
            .context("failed to render host_overlay template")?;
        let overlay = self.get(&name).with_context(|| {
            format!(
                "configured host_overlay {} not found",
                crate::ui::style::overlay(name).for_stderr()
            )
        })?;
        Ok(Some(overlay))
    }

    /// Read root apply policy independently of the host data used by every command.
    pub fn apply_config(&self) -> Result<ApplyConfig> {
        Ok(self.root_config()?.apply)
    }

    /// Read secret policy from the repository root, never from an overlay cascade.
    pub fn secrets_config(&self) -> Result<crate::secrets::SecretsConfig> {
        Ok(self.root_config()?.secrets)
    }

    pub fn crypt_config(&self) -> Result<crate::crypt::CryptConfig> {
        Ok(self.root_config()?.crypt)
    }

    /// One-shot, non-cascading read of the repository root's own
    /// descriptor. Unlike `Overlay::new`'s ancestor-chain cascade
    /// (ADR-002), this reads *only* `self.root`'s file: `format` and
    /// `overlays` are root-scoped fields with no meaning cascaded
    /// per-overlay (ADR-018).
    ///
    /// Distinguishes "no root config file" (`Ok(RootConfig::default())`)
    /// from "root config file exists but fails to parse/deserialize"
    /// (`Err`, with context) — the two used to be conflated via
    /// `.ok().unwrap_or_default()`, which silently treated a malformed
    /// `over.toml` the same as an absent one and broke `host_overlay`'s
    /// own documented hard-error contract above.
    fn root_config(&self) -> Result<RootConfig> {
        let (values, _) = self.root_source()?;
        let basename = self.root.join(BASENAME);
        if let Some(value) = values.get("overlays") {
            let ValueKind::Array(entries) = &value.kind else {
                bail!(
                    "`overlays` must be a list of strings in {}",
                    basename.display()
                );
            };
            // Reject scalars that config would otherwise coerce into path strings.
            for (index, entry) in entries.iter().enumerate() {
                if !matches!(entry.kind, ValueKind::String(_)) {
                    bail!(
                        "`overlays[{}]` must be a path or glob string in {}",
                        index + 1,
                        basename.display()
                    );
                }
            }
        }
        // config can coerce scalar values into strings; a remote must be literal text.
        if let Some(value) = values.get("repository") {
            let ValueKind::String(remote) = &value.kind else {
                bail!(
                    "`repository` must be a Git remote string in {}",
                    basename.display()
                );
            };
            validate_repository_remote(remote)
                .with_context(|| format!("invalid `repository` in {}", basename.display()))?;
        }
        for section in ["secrets", "crypt"] {
            if let Some(value) = values.get(section)
                && let ValueKind::Table(settings) = &value.kind
                && let Some(value) = settings.get("commit_messages")
                && let ValueKind::Table(messages) = &value.kind
            {
                // config otherwise coerces numeric/boolean subjects into strings.
                for value in messages.values() {
                    anyhow::ensure!(
                        matches!(value.kind, ValueKind::String(_)),
                        "{section}.commit_messages values must be strings"
                    );
                }
            }
        }
        // Deployment opt-ins must not be enabled by config's string/number coercion.
        for command in ["apply", "sync"] {
            if let Some(value) = values.get(command)
                && let ValueKind::Table(settings) = &value.kind
                && let Some(value) = settings.get("default_to_host")
                && !matches!(value.kind, ValueKind::Boolean(_))
            {
                bail!(
                    "`{command}.default_to_host` must be a boolean in {}",
                    basename.display()
                );
            }
        }
        Config::builder()
            .add_source(super::paths::ScopedSource(values))
            .build()?
            .try_deserialize()
            .with_context(|| {
                format!(
                    "invalid repository root config {}",
                    crate::ui::style::path(basename.display()).for_stderr()
                )
            })
    }

    /// Keep readable root declarations available to lint even if another field
    /// prevents deserializing the complete root configuration.
    pub(crate) fn root_source(&self) -> Result<(config::Map<String, config::Value>, PathBuf)> {
        let basename = self.root.join(BASENAME);
        let Some(path) = basename.to_str() else {
            return Ok((config::Map::new(), basename));
        };
        let mut values = File::with_name(path).required(false)
            .collect()
            .map_err(|_| {
                // Parser excerpts can contain executable commands with embedded secrets.
                anyhow::anyhow!(
                    "failed to load repository root config '{}': check descriptor syntax (source contents omitted)",
                    basename.display()
                )
            })?;
        let descriptor = super::schema::descriptor_path(&values, &self.root)?;
        self.warnings
            .report(super::schema::normalize(&mut values, &descriptor));
        Ok((values, descriptor))
    }
}

/// The repository root's own descriptor fields, read once and not
/// cascaded to overlays (ADR-018) — see [`Repository::root_config`].
#[derive(Debug, Deserialize, Default)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub(super) struct RootConfig {
    /// Automatically committed access mutations.
    #[serde(default)]
    crypt: crate::crypt::CryptConfig,
    /// Automatic native-secret commit messages.
    #[serde(default)]
    secrets: crate::secrets::SecretsConfig,
    #[serde(default)]
    sync: SyncConfig,
    #[serde(default)]
    hooks: crate::hooks::Hooks,
    /// Preferred format for descriptors written by over new: toml or yaml.
    format: Option<Format>,
    /// Directories or glob patterns declaring overlays without local descriptors.
    overlays: Option<Vec<String>>,
    /// Repository-relative machine context supplying host values and inspection fallback.
    host_overlay: Option<String>,
    /// Root-only defaults for applying overlays.
    #[serde(default)]
    apply: ApplyConfig,
    /// Canonical literal Git remote; SCP-style remotes and local paths are supported.
    // The root loader validates every present value as literal text before deserialization.
    #[cfg_attr(
        feature = "schema",
        schemars(default, with = "String", skip_serializing_if = "Option::is_none")
    )]
    repository: Option<String>,
}

/// Root-only policy for applying overlays.
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(default)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "schema", schemars(deny_unknown_fields))]
pub struct ApplyConfig {
    /// Allow apply to select the host when neither explicit nor active context exists.
    pub default_to_host: bool,
}

/// Root sync target policy and opt-in synchronization of the Over source repository.
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(default)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "schema", schemars(deny_unknown_fields))]
pub struct SyncConfig {
    /// Allow sync to select the host when neither explicit nor active context exists.
    pub default_to_host: bool,
    pub pull: bool,
    pub push: bool,
}

#[cfg(test)]
mod apply_config_tests {
    use super::*;

    #[rstest::rstest]
    #[case("toml", "", false)]
    #[case("toml", "[apply]", false)]
    #[case("toml", "[apply]\ndefault_to_host = false", false)]
    #[case("toml", "[apply]\ndefault_to_host = true", true)]
    #[case("yaml", "apply: {}", false)]
    #[case("yaml", "apply:\n  default_to_host: false", false)]
    #[case("yaml", "apply:\n  default_to_host: true", true)]
    fn apply_settings_default_to_conservative_selection(
        #[case] extension: &str,
        #[case] descriptor: &str,
        #[case] enabled: bool,
    ) {
        let temp = tempfile::tempdir().unwrap();
        fs::write(temp.path().join(format!("over.{extension}")), descriptor).unwrap();
        let repo = Repository::new(temp.path().to_path_buf());
        assert_eq!(repo.apply_config().unwrap().default_to_host, enabled);
    }

    #[rstest::rstest]
    #[case("apply = true")]
    #[case("apply.default_to_host = []")]
    fn malformed_apply_settings_cannot_enable_deployment(#[case] descriptor: &str) {
        let temp = tempfile::tempdir().unwrap();
        fs::write(temp.path().join("over.toml"), descriptor).unwrap();
        assert!(
            Repository::new(temp.path().to_path_buf())
                .apply_config()
                .is_err()
        );
    }

    #[rstest::rstest]
    fn host_fallback_settings_reject_non_boolean_values(
        #[values("apply", "sync")] command: &str,
        #[values("1", "0", "1.0", "\"true\"", "\"false\"", "[]", "{}")] value: &str,
    ) {
        let temp = tempfile::tempdir().unwrap();
        fs::write(
            temp.path().join("over.toml"),
            format!("{command}.default_to_host = {value}"),
        )
        .unwrap();
        let repo = Repository::new(temp.path().to_path_buf());
        let error = repo.root_config().unwrap_err().to_string();
        assert!(
            error.contains(&format!("{command}.default_to_host` must be a boolean")),
            "{error}"
        );
    }
}

#[cfg(test)]
mod sync_config_tests {
    use super::*;

    #[rstest::rstest]
    #[case("toml", "", false, false)]
    #[case("toml", "[sync]", false, false)]
    #[case("toml", "[sync]\npull = true", true, false)]
    #[case("toml", "[sync]\npush = true", false, true)]
    #[case("yaml", "sync: {}", false, false)]
    #[case("yaml", "sync:\n  pull: true", true, false)]
    #[case("yml", "sync:\n  push: true", false, true)]
    fn root_sync_settings_default_each_missing_key_to_false(
        #[case] extension: &str,
        #[case] descriptor: &str,
        #[case] pull: bool,
        #[case] push: bool,
    ) {
        let temp = tempfile::tempdir().unwrap();
        fs::write(temp.path().join(format!("over.{extension}")), descriptor).unwrap();
        let repo = Repository::new(temp.path().to_path_buf());
        assert_eq!(
            repo.sync_config().unwrap(),
            SyncConfig {
                pull,
                push,
                default_to_host: false
            }
        );
    }

    #[rstest::rstest]
    #[case("toml", "[sync]\ndefault_to_host = true", true)]
    #[case("toml", "[sync]\ndefault_to_host = false", false)]
    #[case("yaml", "sync:\n  default_to_host: true", true)]
    #[case("yaml", "sync:\n  default_to_host: false", false)]
    fn sync_host_fallback_is_an_independent_root_opt_in(
        #[case] extension: &str,
        #[case] descriptor: &str,
        #[case] enabled: bool,
    ) {
        let temp = tempfile::tempdir().unwrap();
        fs::write(temp.path().join(format!("over.{extension}")), descriptor).unwrap();
        let repo = Repository::new(temp.path().to_path_buf());
        assert_eq!(
            repo.sync_config().unwrap(),
            SyncConfig {
                default_to_host: enabled,
                pull: false,
                push: false
            }
        );
        assert!(!repo.apply_config().unwrap().default_to_host);
    }

    #[test]
    fn malformed_sync_settings_are_errors() {
        let temp = tempfile::tempdir().unwrap();
        fs::write(temp.path().join("over.toml"), "[sync]\npull = []").unwrap();
        assert!(
            Repository::new(temp.path().to_path_buf())
                .sync_config()
                .is_err()
        );
    }
}

fn validate_repository_remote(remote: &str) -> Result<()> {
    if remote.trim().is_empty()
        || remote.trim() != remote
        || remote.chars().any(char::is_control)
        || remote.contains("{{")
        || remote.contains("{%")
    {
        bail!("expected a nonempty literal Git remote without control characters or templates");
    }
    if let Some((scheme, address)) = remote.split_once("://") {
        // Canonical SSH may be unreachable until apply; validate syntax, never connect.
        if scheme.is_empty()
            || !scheme
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c))
            || address.is_empty()
            || address.chars().any(char::is_whitespace)
            || (scheme != "file" && address.starts_with('/'))
        {
            bail!("malformed Git remote URL");
        }
    } else if let Some((host, path)) = remote.split_once(':') {
        // Drive-letter paths are local paths, not SCP-style SSH remotes.
        let drive_path = host.len() == 1 && (path.starts_with('/') || path.starts_with('\\'));
        if !drive_path
            && (host.is_empty() || path.is_empty() || host.chars().any(char::is_whitespace))
        {
            bail!("malformed SCP-style Git remote");
        }
    }
    git2::Remote::create_detached(remote)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs;

    use tempfile::TempDir;

    use super::*;

    #[rstest::rstest]
    #[case("git@example.invalid:user/dotfiles.git")]
    #[case("ssh://git@example.invalid/user/dotfiles.git")]
    #[case("https://example.invalid/user/dotfiles.git")]
    #[case("file:///media/usb/dotfiles.git")]
    #[case("/media/usb/dotfiles.git")]
    #[case("../dotfiles.git")]
    #[case("/media/my usb/dotfiles.git")]
    #[case("C:\\dotfiles.git")]
    fn canonical_remote_validation_accepts_git_addresses_without_contacting_them(
        #[case] remote: &str,
    ) {
        validate_repository_remote(remote).unwrap();
    }

    #[test]
    fn display_shows_the_root_path() {
        #[cfg(unix)]
        let root = PathBuf::from("/some/dotfiles");
        #[cfg(windows)]
        let root = PathBuf::from("C:\\some\\dotfiles");

        let repo = Repository::new(root.clone());
        assert_eq!(repo.to_string(), root.display().to_string());
    }

    #[test]
    fn preferred_format_returns_toml_from_toml_config() {
        let tmp = TempDir::new().unwrap();
        fs::write(tmp.path().join("over.toml"), b"format = \"toml\"").unwrap();
        let repo = Repository::new(tmp.path().to_path_buf());
        assert_eq!(repo.preferred_format(), Some(Format::Toml));
    }

    #[test]
    fn preferred_format_returns_yaml_from_toml_config() {
        let tmp = TempDir::new().unwrap();
        fs::write(tmp.path().join("over.toml"), b"format = \"yaml\"").unwrap();
        let repo = Repository::new(tmp.path().to_path_buf());
        assert_eq!(repo.preferred_format(), Some(Format::Yaml));
    }

    #[test]
    fn preferred_format_returns_yaml_from_yaml_config() {
        let tmp = TempDir::new().unwrap();
        fs::write(tmp.path().join("over.yaml"), b"format: yaml").unwrap();
        let repo = Repository::new(tmp.path().to_path_buf());
        assert_eq!(repo.preferred_format(), Some(Format::Yaml));
    }

    #[test]
    fn preferred_format_returns_none_when_no_config() {
        let tmp = TempDir::new().unwrap();
        let repo = Repository::new(tmp.path().to_path_buf());
        assert_eq!(repo.preferred_format(), None);
    }

    #[test]
    fn preferred_format_returns_none_when_field_absent() {
        let tmp = TempDir::new().unwrap();
        fs::write(tmp.path().join("over.toml"), b"target = \"~\"").unwrap();
        let repo = Repository::new(tmp.path().to_path_buf());
        assert_eq!(repo.preferred_format(), None);
    }

    #[test]
    fn preferred_format_returns_none_for_invalid_value() {
        let tmp = TempDir::new().unwrap();
        fs::write(tmp.path().join("over.toml"), b"format = \"invalid\"").unwrap();
        let repo = Repository::new(tmp.path().to_path_buf());
        assert_eq!(repo.preferred_format(), None);
    }

    #[test]
    fn preferred_format_ignores_extra_fields() {
        let tmp = TempDir::new().unwrap();
        fs::write(
            tmp.path().join("over.toml"),
            b"format = \"yaml\"\ntarget = \"~\"\ndescription = \"root\"",
        )
        .unwrap();
        let repo = Repository::new(tmp.path().to_path_buf());
        assert_eq!(repo.preferred_format(), Some(Format::Yaml));
    }

    #[test]
    fn root_and_overlay_loads_share_source_attributed_warnings_and_reread_changes() {
        let temp = TempDir::new().unwrap();
        let descriptor = temp.path().join("over.yaml");
        fs::write(&descriptor, "extra: true\nhooks: {unknown: false}\n").unwrap();
        fs::create_dir(temp.path().join("selected")).unwrap();
        let repo = Repository::new(temp.path().into()).collecting_warnings();
        assert!(repo.hooks().unwrap().is_empty());
        repo.get("selected").unwrap();
        repo.clone().hooks().unwrap();
        let warnings = repo.warnings.warnings();
        assert_eq!(warnings.len(), 2);
        assert!(
            warnings.iter().all(|warning| warning.file == descriptor),
            "{warnings:?}"
        );
        fs::write(&descriptor, "other_extra: true\n").unwrap();
        repo.hooks().unwrap();
        assert_eq!(repo.warnings.warnings().len(), 3);
    }

    #[test]
    fn overlays_skips_badly_formatted_file() {
        let tmp = TempDir::new().unwrap();
        // Valid overlay
        let valid = tmp.path().join("valid");
        fs::create_dir_all(&valid).unwrap();
        fs::write(valid.join("over.toml"), "target = \"~\"").unwrap();
        // Badly formatted overlay (invalid TOML)
        let bad = tmp.path().join("bad");
        fs::create_dir_all(&bad).unwrap();
        fs::write(bad.join("over.toml"), "{{{{invalid toml}}}}").unwrap();

        let repo = Repository::new(tmp.path().to_path_buf());
        let overlays = repo.overlays().unwrap();
        assert_eq!(overlays.len(), 1);
        assert_eq!(overlays[0].name, "valid");
    }

    #[test]
    fn overlays_skips_parent_when_child_exists() {
        let tmp = TempDir::new().unwrap();
        // Parent overlay
        let parent = tmp.path().join("parent");
        fs::create_dir_all(&parent).unwrap();
        fs::write(parent.join("over.toml"), "target = \"~\"").unwrap();
        // Child overlay (more specific, should win)
        let child = parent.join("child");
        fs::create_dir_all(&child).unwrap();
        fs::write(child.join("over.toml"), "target = \"~\"").unwrap();

        let repo = Repository::new(tmp.path().to_path_buf());
        let overlays = repo.overlays().unwrap();
        assert_eq!(overlays.len(), 1);
        assert_eq!(overlays[0].name, "parent/child");
    }

    #[rstest::rstest]
    #[case("toml")]
    #[case("yaml")]
    #[case("yml")]
    fn overlay_declarations_accept_only_lists_of_literal_strings(#[case] extension: &str) {
        let tmp = TempDir::new().unwrap();
        let descriptor = tmp.path().join(format!("over.{extension}"));
        let repo = Repository::new(tmp.path().to_path_buf());
        for entries in ["[]", "['shared', 'hosts/*']"] {
            let source = if extension == "toml" {
                format!("overlays = {entries}")
            } else {
                format!("overlays: {entries}")
            };
            fs::write(&descriptor, source).unwrap();
            assert!(repo.root_config().is_ok());
        }
        let legacy = if extension == "toml" {
            "[{path = 'shared'}]"
        } else {
            "[{path: shared}]"
        };
        for entries in [
            "'shared'",
            "false",
            "[false]",
            "[42]",
            "['shared', false]",
            legacy,
        ] {
            let source = if extension == "toml" {
                format!("overlays = {entries}")
            } else {
                format!("overlays: {entries}")
            };
            fs::write(&descriptor, source).unwrap();
            let error = repo.root_config().unwrap_err().to_string();
            assert!(error.contains("overlays"), "{error}");
        }
    }

    #[test]
    fn overlays_discovers_root_declared_directory_without_local_descriptor() {
        let tmp = TempDir::new().unwrap();
        fs::write(
            tmp.path().join("over.toml"),
            "target = \"~\"\noverlays = ['hosts/*']",
        )
        .unwrap();
        // No `over.*` at all in `hosts/laptop` — must still be discovered
        // and resolve `target` from the repository root config.
        fs::create_dir_all(tmp.path().join("hosts/laptop")).unwrap();

        let repo = Repository::new(tmp.path().to_path_buf());
        let overlays = repo.overlays().unwrap();
        assert_eq!(overlays.len(), 1);
        assert_eq!(overlays[0].name, "hosts/laptop");
        assert_eq!(overlays[0].target, "~");
    }

    #[test]
    fn overlays_merges_declared_and_descriptor_discovery_without_duplicates() {
        let tmp = TempDir::new().unwrap();
        fs::write(
            tmp.path().join("over.toml"),
            "target = \"~\"\noverlays = ['shared']",
        )
        .unwrap();
        // Also has its own local descriptor — matched by both mechanisms.
        let shared = tmp.path().join("shared");
        fs::create_dir_all(&shared).unwrap();
        fs::write(shared.join("over.toml"), "target = \"~/shared\"").unwrap();

        let repo = Repository::new(tmp.path().to_path_buf());
        let overlays = repo.overlays().unwrap();
        assert_eq!(overlays.len(), 1, "should not produce a duplicate entry");
        assert_eq!(overlays[0].name, "shared");
        assert_eq!(overlays[0].target, "~/shared");
    }

    #[test]
    fn host_overlay_returns_none_when_absent() {
        let tmp = TempDir::new().unwrap();
        let repo = Repository::new(tmp.path().to_path_buf());
        let ctx = exec::Context::builder().repository(repo.clone()).build();
        assert!(repo.host_overlay(&ctx).unwrap().is_none());
        assert!(!repo.apply_config().unwrap().default_to_host);
    }

    #[rstest::rstest]
    #[case("", false)]
    #[case("[apply]", false)]
    #[case("apply.default_to_host = false", false)]
    #[case("apply.default_to_host = true", true)]
    fn only_the_root_can_enable_automatic_host_application(
        #[case] root: &str,
        #[case] enabled: bool,
    ) {
        let tmp = TempDir::new().unwrap();
        fs::write(tmp.path().join("over.toml"), root).unwrap();
        fs::create_dir_all(tmp.path().join("child")).unwrap();
        fs::write(
            tmp.path().join("child/over.toml"),
            "apply.default_to_host = true\nsync.default_to_host = true\nhost_overlay = 'child'",
        )
        .unwrap();
        let repo = Repository::new(tmp.path().to_path_buf());
        let ctx = exec::Context::builder().repository(repo.clone()).build();
        repo.get("child").unwrap();
        assert_eq!(repo.apply_config().unwrap().default_to_host, enabled);
        assert!(!repo.sync_config().unwrap().default_to_host);
        assert!(repo.host_overlay(&ctx).unwrap().is_none());
    }

    #[test]
    fn host_overlay_resolves_static_name() {
        let tmp = TempDir::new().unwrap();
        fs::write(tmp.path().join("over.toml"), "host_overlay = \"myoverlay\"").unwrap();
        let ov = tmp.path().join("myoverlay");
        fs::create_dir_all(&ov).unwrap();
        fs::write(ov.join("over.toml"), "target = \"~\"").unwrap();

        let repo = Repository::new(tmp.path().to_path_buf());
        let ctx = exec::Context::builder().repository(repo.clone()).build();
        let overlay = repo.host_overlay(&ctx).unwrap().unwrap();
        assert_eq!(overlay.name, "myoverlay");
    }

    #[rstest::rstest]
    #[case("hostname", "laptop")]
    #[case("distro", "ubuntu")]
    #[case("distro_id", "ubuntu")]
    fn host_overlay_selection_accepts_machine_facts_and_the_deprecated_alias(
        #[case] attribute: &str,
        #[case] value: &str,
    ) {
        let tmp = TempDir::new().unwrap();
        fs::write(
            tmp.path().join("over.toml"),
            format!("host_overlay = \"hosts/{{{{ machine.{attribute} }}}}\""),
        )
        .unwrap();
        let ov = tmp.path().join(format!("hosts/{value}"));
        fs::create_dir_all(&ov).unwrap();
        fs::write(ov.join("over.toml"), "target = \"~\"").unwrap();

        let repo = Repository::new(tmp.path().to_path_buf());
        let machine = exec::MachineInfo {
            os: "linux".to_string(),
            arch: "x86_64".to_string(),
            hostname: "laptop".to_string(),
            username: "tester".to_string(),
            distro: Some("ubuntu".into()),
            distro_name: Some("Ubuntu".into()),
        };
        let ctx = exec::Context::builder()
            .repository(repo.clone())
            .machine(machine)
            .build();
        let overlay = repo.host_overlay(&ctx).unwrap().unwrap();
        assert_eq!(overlay.name, format!("hosts/{value}"));
    }

    #[test]
    fn host_overlay_errors_on_malformed_root_config_instead_of_falling_through() {
        let tmp = TempDir::new().unwrap();
        // Syntactically invalid TOML: must be a hard error, never silently
        // treated as "no host_overlay configured" (see root_config's
        // doc comment — this used to regress into `Ok(None)`).
        fs::write(tmp.path().join("over.toml"), "{{{{not valid toml}}}}").unwrap();
        let repo = Repository::new(tmp.path().to_path_buf());
        let ctx = exec::Context::builder().repository(repo.clone()).build();
        assert!(repo.host_overlay(&ctx).is_err());
    }

    #[test]
    fn host_overlay_errors_when_named_overlay_missing() {
        let tmp = TempDir::new().unwrap();
        fs::write(
            tmp.path().join("over.toml"),
            "host_overlay = \"does-not-exist\"",
        )
        .unwrap();
        let repo = Repository::new(tmp.path().to_path_buf());
        let ctx = exec::Context::builder().repository(repo.clone()).build();
        assert!(repo.host_overlay(&ctx).is_err());
    }

    #[test]
    fn host_overlay_errors_on_invalid_template_syntax() {
        let tmp = TempDir::new().unwrap();
        fs::write(
            tmp.path().join("over.toml"),
            "host_overlay = \"{{ invalid\"",
        )
        .unwrap();
        let repo = Repository::new(tmp.path().to_path_buf());
        let ctx = exec::Context::builder().repository(repo.clone()).build();
        assert!(repo.host_overlay(&ctx).is_err());
    }

    #[test]
    fn overlays_root_declaration_glob_matching_nothing_is_silently_empty() {
        let tmp = TempDir::new().unwrap();
        fs::write(
            tmp.path().join("over.toml"),
            "target = \"~\"\noverlays = ['nonexistent/*']",
        )
        .unwrap();
        // A legitimate sibling overlay so this test isn't tripped up by
        // the pre-existing (unrelated to #127) edge case where the
        // repository root itself, when it has its own `over.toml` and no
        // descendant overlay at all, is discovered as an overlay with an
        // empty name — the root is always a path-prefix of every other
        // discovered dir and gets skipped by the "more specific overlay
        // wins" rule below as soon as one exists.
        let other = tmp.path().join("other");
        fs::create_dir_all(&other).unwrap();
        fs::write(other.join("over.toml"), "target = \"~\"").unwrap();

        let repo = Repository::new(tmp.path().to_path_buf());
        let overlays = repo.overlays().unwrap();
        assert_eq!(overlays.len(), 1);
        assert_eq!(overlays[0].name, "other");
    }
}
