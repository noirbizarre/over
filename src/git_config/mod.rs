//! Round-trip explicitly owned Git settings without applying unrelated overlay actions.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail, ensure};
use globset::{Glob, GlobSet, GlobSetBuilder};
use noyalib::compat::serde_yaml as serde_yml;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::actions::git::config::{ConfigValue, GitConfig, GitRepoConfig};
use crate::actions::git::index::IndexLock;
use crate::overlays::Overlay;
use crate::status::configuration::normalized_key;

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Policy {
    #[serde(default)]
    pub ignore: Vec<String>,
}

pub type Settings = BTreeMap<String, ConfigValue>;
pub type Edits = BTreeMap<String, Option<ConfigValue>>;

#[derive(Clone, Debug)]
struct Document {
    path: PathBuf,
    original: Vec<u8>,
    value: Value,
    entry: Option<Vec<String>>,
}

/// A snapshot owns source provenance so inherited keys are never flattened into a child.
pub struct Snapshot {
    documents: Vec<Document>,
    config_path: Vec<String>,
    live_path: PathBuf,
    live_bytes: Option<Vec<u8>>,
    pub live: Settings,
    pub desired: Settings,
    pub ignore: Vec<String>,
    structured: BTreeSet<String>,
}

fn read_bytes(path: &Path) -> Result<Option<Vec<u8>>> {
    crate::utils::found(fs::read(path)).with_context(|| format!("cannot read {}", path.display()))
}

fn parse(path: &Path, bytes: &[u8]) -> Result<Value> {
    let text = std::str::from_utf8(bytes).context("descriptor is not UTF-8")?;
    // Parser errors can contain source lines (including credentials), so omit their contents.
    if path.extension().is_some_and(|ext| ext == "toml") {
        toml::from_str(text).map_err(|_| anyhow!("invalid TOML descriptor: {}", path.display()))
    } else {
        serde_yml::from_str(text)
            .map_err(|_| anyhow!("invalid YAML descriptor: {}", path.display()))
    }
}

fn at<'a>(mut value: &'a Value, path: &[String]) -> Option<&'a Value> {
    for key in path {
        value = value.get(key)?;
    }
    Some(value)
}

fn at_mut<'a>(mut value: &'a mut Value, path: &[String]) -> Option<&'a mut Value> {
    for key in path {
        value = value.get_mut(key)?;
    }
    Some(value)
}

fn normalized_path(path: &Path) -> PathBuf {
    path.components().collect()
}

fn entry_path(value: &Value, directory: &Path, logical_source: &Path) -> Option<Vec<String>> {
    let git = value.get("git")?;
    if git.is_string() || git.get("url").is_some() {
        return (normalized_path(directory) == normalized_path(logical_source))
            .then(|| vec!["git".into()]);
    }
    git.as_object()?.keys().find_map(|key| {
        (normalized_path(&directory.join(key)) == normalized_path(logical_source))
            .then(|| vec!["git".into(), key.clone()])
    })
}

fn config_from(value: Option<&Value>) -> Result<Settings> {
    match value {
        Some(value) => {
            let config: GitConfig = serde_json::from_value(value.clone())
                .map_err(|_| anyhow!("invalid Git configuration declaration"))?;
            Ok(config
                .entries
                .into_iter()
                .map(|(key, value)| (normalized_key(&key), value))
                .collect())
        }
        None => Ok(Settings::new()),
    }
}

/// Include files contribute to Git's effective values but are never owned by this operation.
fn read_live(path: &Path) -> Result<(Settings, BTreeSet<String>)> {
    let mut direct: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut included = BTreeSet::new();
    if !path.try_exists()? {
        return Ok((Settings::new(), included));
    }
    let config = git2::Config::open(path).context("cannot open repository config")?;
    let mut entries = config.entries(None)?;
    while let Some(entry) = entries.next() {
        let entry = entry.context("cannot read repository config entry")?;
        let key = normalized_key(entry.name().context("Git config key is not UTF-8")?);
        if entry.include_depth() > 0 {
            included.insert(key);
            continue;
        }
        let value = if entry.has_value() {
            entry.value().context("Git config value is not UTF-8")?
        } else {
            // A valueless Git boolean means true, not the empty string (which means false).
            "true"
        };
        direct.entry(key).or_default().push(value.to_owned());
    }
    Ok((
        direct
            .into_iter()
            .map(|(key, mut values)| {
                let value = if values.len() == 1 {
                    ConfigValue::Scalar(values.remove(0))
                } else {
                    ConfigValue::Multiple(values)
                };
                (key, value)
            })
            .collect(),
        included,
    ))
}

fn protected(key: &str) -> bool {
    key == "over.overlay"
        || key.starts_with("include.")
        || key.starts_with("includeif.")
        || key.starts_with("extensions.")
        || matches!(
            key,
            "core.bare"
                | "core.worktree"
                | "core.repositoryformatversion"
                | "core.logallrefupdates"
        )
}

impl Snapshot {
    pub fn load(
        overlay: &Overlay,
        logical: &str,
        repo: &git2::Repository,
        worktree: bool,
    ) -> Result<Self> {
        let declaration = overlay
            .git
            .as_ref()
            .and_then(|entries| entries.get(logical))
            .ok_or_else(|| {
                anyhow!("overlay has no Git declaration for {logical}; use over git mount first")
            })?;
        let config_path = if worktree {
            let enabled = match repo.config()?.get_bool("extensions.worktreeConfig") {
                Ok(enabled) => enabled,
                Err(error) if error.code() == git2::ErrorCode::NotFound => false,
                Err(_) => bail!("invalid extensions.worktreeConfig setting"),
            };
            ensure!(
                enabled,
                "--worktree requires extensions.worktreeConfig to be enabled"
            );
            if repo.is_worktree() {
                let name = repo
                    .path()
                    .file_name()
                    .and_then(|name| name.to_str())
                    .context("worktree has no UTF-8 administration name")?;
                ensure!(
                    declaration
                        .worktrees
                        .as_ref()
                        .is_some_and(|items| items.contains_key(name)),
                    "current worktree is not declared in the overlay"
                );
                vec!["worktrees".into(), name.into(), "config".into()]
            } else {
                ensure!(
                    declaration.per_worktree_config,
                    "overlay does not enable per-worktree configuration"
                );
                vec!["worktree_config".into()]
            }
        } else {
            vec!["config".into()]
        };
        let live_path = if worktree {
            repo.path().join("config.worktree")
        } else {
            repo.commondir().join("config")
        };
        let live_bytes = read_bytes(&live_path)?;
        let (live, _) = read_live(&live_path)?;
        let mut documents = Vec::new();
        let mut ignore = Vec::new();
        for scope in &overlay.scopes {
            let path = &scope.descriptor;
            let Some(original) = read_bytes(path)? else {
                continue;
            };
            let value = parse(path, &original)?;
            if let Some(policy) = value.get("git_config") {
                let policy: Policy = serde_json::from_value(policy.clone())
                    .map_err(|_| anyhow!("invalid git_config policy in {}", path.display()))?;
                ignore.extend(policy.ignore);
            }
            let entry = entry_path(&value, &scope.root, &overlay.root.join(logical));
            if let Some(patterns) = entry
                .as_ref()
                .and_then(|entry| at(&value, entry))
                .and_then(|entry| entry.get("config_ignore"))
            {
                let patterns: Vec<String> = serde_json::from_value(patterns.clone())
                    .map_err(|_| anyhow!("config_ignore must be a list of patterns"))?;
                ignore.extend(patterns);
            }
            documents.push(Document {
                path: path.clone(),
                original,
                value,
                entry,
            });
        }
        let mut desired = Settings::new();
        for document in &documents {
            if let Some(entry) = &document.entry {
                let path: Vec<_> = entry.iter().chain(&config_path).cloned().collect();
                desired.extend(config_from(at(&document.value, &path))?);
            }
        }
        ensure!(
            documents.iter().any(|document| document.entry.is_some()),
            "cannot locate declaring descriptor"
        );
        let mut structured = BTreeSet::new();
        if !worktree {
            project_structured(declaration, &mut desired, &mut structured);
        }
        patterns(&ignore)?;
        Ok(Self {
            documents,
            config_path,
            live_path,
            live_bytes,
            live,
            desired,
            ignore,
            structured,
        })
    }

    pub fn editable(&self, key: &str) -> bool {
        !protected(key) && !self.structured.contains(key)
    }

    pub fn check_editable(&self, key: &str) -> Result<()> {
        ensure!(
            !protected(key),
            "{key} is repository administration configuration"
        );
        ensure!(
            !self.structured.contains(key),
            "{key} is controlled by a structured Git declaration; edit that field instead"
        );
        // Ask libgit2 to validate names without modifying any real repository.
        let config = git2::Config::new()?;
        match config.get_entry(key) {
            // An empty handle cannot contain the key; only valid names reach this lookup.
            Err(error) if error.code() == git2::ErrorCode::NotFound => {}
            Err(_) => bail!("invalid Git configuration key"),
            Ok(_) => {}
        }
        Ok(())
    }

    pub fn diff_inputs(&self, keys: &BTreeSet<String>) -> (String, String) {
        let mut overlay = String::new();
        let mut local = String::new();
        for key in keys {
            let before = self.desired.get(key);
            let after = self.live.get(key);
            // Declared remote push refspecs are additive during provisioning, unlike fetch lists.
            let contains_push = self.structured.contains(key)
                && key.ends_with(".push")
                && before.zip(after).is_some_and(|(before, after)| {
                    before
                        .scalar()
                        .is_some_and(|value| after.values().iter().any(|actual| actual == value))
                });
            if equivalent(before, after) || contains_push {
                continue;
            }
            // Render only drift so equivalent or excluded settings cannot leak into diff context.
            for (text, value) in [(&mut overlay, before), (&mut local, after)] {
                for value in value.into_iter().flat_map(ConfigValue::values) {
                    text.push_str(&format!(
                        "{} = {}\n",
                        snapshot_escaped(key),
                        snapshot_escaped(value)
                    ));
                }
            }
        }
        (overlay, local)
    }

    pub fn plan(&self, edits: &Edits, write_live: bool) -> Result<ChangeSet> {
        for key in edits.keys() {
            self.check_editable(key)?;
        }
        ensure!(
            edits
                .values()
                .flatten()
                .all(|value| !value.values().is_empty()),
            "Git config value lists must not be empty"
        );
        let mut documents = self.documents.clone();
        for (key, value) in edits {
            let mut owner = None;
            for (index, document) in documents.iter_mut().enumerate() {
                let Some(entry) = &document.entry else {
                    continue;
                };
                let path: Vec<_> = entry.iter().chain(&self.config_path).cloned().collect();
                if config_from(at(&document.value, &path))?.contains_key(key) {
                    owner = Some(index);
                    if value.is_none()
                        && let Some(config) = at_mut(&mut document.value, &path)
                    {
                        remove_key(config, "", key);
                    }
                }
            }
            if let Some(value) = value {
                let owner = owner
                    .or_else(|| {
                        documents
                            .iter()
                            .rposition(|document| document.entry.is_some())
                    })
                    .context("cannot locate configuration source")?;
                let document = &mut documents[owner];
                let entry = document
                    .entry
                    .as_ref()
                    .context("missing repository source")?;
                let entry =
                    at_mut(&mut document.value, entry).context("missing repository entry")?;
                if let Some(url) = entry.as_str() {
                    *entry = json!({"url": url});
                }
                // Named worktrees also allow branch-string shorthand.
                if self.config_path.len() == 3 {
                    let named = entry
                        .get_mut("worktrees")
                        .and_then(|items| items.get_mut(&self.config_path[1]))
                        .context("cannot locate named worktree declaration")?;
                    if let Some(branch) = named.as_str() {
                        *named = json!({"branch": branch});
                    }
                }
                let mut config = entry;
                for component in &self.config_path {
                    config = config
                        .as_object_mut()
                        .context("invalid config container")?
                        .entry(component.clone())
                        .or_insert_with(|| json!({}));
                }
                if !replace_key(config, "", key, &serde_json::to_value(value)?) {
                    config
                        .as_object_mut()
                        .context("invalid config mapping")?
                        .insert(key.clone(), serde_json::to_value(value)?);
                }
            }
        }
        let mut files = Vec::new();
        for (before, after) in self.documents.iter().zip(&documents) {
            if before.value == after.value {
                continue;
            }
            let bytes = crate::document_edit::reconcile(
                &before.path,
                std::str::from_utf8(&before.original)?,
                &before.value,
                &after.value,
            )?
            .into_bytes();
            parse(&before.path, &bytes)?;
            files.push(FileEdit {
                path: before.path.clone(),
                before: Some(before.original.clone()),
                after: bytes,
            });
        }
        if write_live && !edits.is_empty() {
            let (_, included) = read_live(&self.live_path)?;
            ensure!(
                !edits.keys().any(|key| included.contains(key)),
                "selected settings also occur in an included file; edit that file explicitly"
            );
            // Live writes must compare complete sequences: last-value equality would drop appends.
            if edits.iter().any(|(key, value)| {
                self.live.get(key).map(ConfigValue::values)
                    != value.as_ref().map(ConfigValue::values)
            }) {
                let changed = edits
                    .iter()
                    .filter(|(key, value)| {
                        self.live.get(*key).map(ConfigValue::values)
                            != value.as_ref().map(ConfigValue::values)
                    })
                    .map(|(key, value)| (key.clone(), value.clone()))
                    .collect();
                let after = crate::document_edit::git::edit(
                    std::str::from_utf8(self.live_bytes.as_deref().unwrap_or_default())?,
                    &changed,
                )?;
                files.push(FileEdit {
                    path: self.live_path.clone(),
                    before: self.live_bytes.clone(),
                    after: after.into_bytes(),
                });
            }
        }
        // Revalidate even unchanged source files: ownership and policy may have changed during selection.
        let mut dependencies: Vec<_> = self
            .documents
            .iter()
            .map(|document| (document.path.clone(), Some(document.original.clone())))
            .collect();
        dependencies.push((self.live_path.clone(), self.live_bytes.clone()));
        Ok(ChangeSet {
            files,
            dependencies,
            live_check: write_live
                .then(|| (self.live_path.clone(), edits.keys().cloned().collect())),
        })
    }
}

/// Replace the URL a descriptor declares for `remote`, wherever that declaration is written.
///
/// `origin` is declared by the repository's own URL, unless `remotes.origin` overrides it.
fn replace_declared_url(entry: &mut Value, remote: &str, url: &str) -> bool {
    // The short form declares the remote as just its URL string.
    if let Some(slot) = entry
        .get_mut("remotes")
        .and_then(|remotes| remotes.get_mut(remote))
        .filter(|declared| declared.is_string())
    {
        *slot = json!(url);
        return true;
    }
    if let Some(slot) = entry
        .get_mut("remotes")
        .and_then(|remotes| remotes.get_mut(remote))
        .and_then(|remote| remote.get_mut("url"))
    {
        *slot = json!(url);
        return true;
    }
    if remote != "origin" {
        return false;
    }
    // The short form declares the URL as the whole entry.
    if entry.is_string() {
        *entry = json!(url);
        return true;
    }
    if let Some(slot) = entry.get_mut("url") {
        *slot = json!(url);
        return true;
    }
    false
}

/// Plan writing remote URLs found in a repository into the descriptors that declare them.
///
/// `urls` maps remote names to the URL to record. The last descriptor declaring a remote
/// receives the change, because it is the one whose value wins when the overlay is loaded.
pub fn backport_remote_urls(
    overlay: &Overlay,
    logical: &str,
    urls: &BTreeMap<String, String>,
) -> Result<ChangeSet> {
    let mut documents = Vec::new();
    for scope in &overlay.scopes {
        let Some(original) = read_bytes(&scope.descriptor)? else {
            continue;
        };
        let value = parse(&scope.descriptor, &original)?;
        let entry = entry_path(&value, &scope.root, &overlay.root.join(logical));
        documents.push(Document {
            path: scope.descriptor.clone(),
            original,
            value,
            entry,
        });
    }
    let mut edited = documents.clone();
    for (remote, url) in urls {
        let replaced = edited.iter_mut().rev().any(|document| {
            document
                .entry
                .as_ref()
                .and_then(|path| at_mut(&mut document.value, path))
                .is_some_and(|entry| replace_declared_url(entry, remote, url))
        });
        ensure!(
            replaced,
            "cannot locate the declaration of the URL of remote {remote}"
        );
    }
    let mut files = Vec::new();
    for (before, after) in documents.iter().zip(&edited) {
        if before.value == after.value {
            continue;
        }
        let bytes = crate::document_edit::reconcile(
            &before.path,
            std::str::from_utf8(&before.original)?,
            &before.value,
            &after.value,
        )?
        .into_bytes();
        parse(&before.path, &bytes)?;
        files.push(FileEdit {
            path: before.path.clone(),
            before: Some(before.original.clone()),
            after: bytes,
        });
    }
    Ok(ChangeSet {
        files,
        // Revalidate every descriptor: another process may edit one while the user is choosing.
        dependencies: documents
            .iter()
            .map(|document| (document.path.clone(), Some(document.original.clone())))
            .collect(),
        live_check: None,
    })
}

fn project_structured(
    config: &GitRepoConfig,
    desired: &mut Settings,
    structured: &mut BTreeSet<String>,
) {
    let mut projected = Settings::new();
    if !config.url.is_empty() {
        projected.insert("remote.origin.url".into(), config.url.clone().into());
    }
    for (name, remote) in config.remotes.iter().flatten() {
        for (key, value) in [
            ("url", Some(&remote.url)),
            ("fetch", remote.fetch.as_ref()),
            ("push", remote.push.as_ref()),
            ("tagopt", remote.tagopt.as_ref()),
        ] {
            if let Some(value) = value {
                let value = if key == "fetch" {
                    ConfigValue::Multiple(vec![value.clone()])
                } else {
                    value.clone().into()
                };
                projected.insert(normalized_key(&format!("remote.{name}.{key}")), value);
            }
        }
        for (key, value) in &remote.extras {
            projected.insert(
                normalized_key(&format!("remote.{name}.{key}")),
                value.clone().into(),
            );
        }
    }
    // Explicit arbitrary config takes precedence over remote provisioning, as it does during apply.
    for (key, value) in projected {
        if !desired.contains_key(&key) {
            structured.insert(key.clone());
        }
        desired.entry(key).or_insert(value);
    }
}

fn remove_key(value: &mut Value, prefix: &str, key: &str) -> bool {
    let Some(map) = value.as_object_mut() else {
        return false;
    };
    let mut changed = false;
    map.retain(|part, value| {
        let dotted = if prefix.is_empty() {
            part.clone()
        } else {
            format!("{prefix}.{part}")
        };
        if value.is_object() {
            let removed = remove_key(value, &dotted, key);
            changed |= removed;
            // Empty containers can own comments and explicit user layout.
            true
        } else {
            let removed = normalized_key(&dotted) == key;
            changed |= removed;
            !removed
        }
    });
    changed
}

fn replace_key(value: &mut Value, prefix: &str, key: &str, replacement: &Value) -> bool {
    let Some(map) = value.as_object_mut() else {
        return false;
    };
    let mut changed = false;
    for (part, value) in map {
        let dotted = if prefix.is_empty() {
            part.clone()
        } else {
            format!("{prefix}.{part}")
        };
        if value.is_object() {
            changed |= replace_key(value, &dotted, key, replacement);
        } else if normalized_key(&dotted) == key {
            *value = replacement.clone();
            changed = true;
        }
    }
    changed
}

pub fn equivalent(left: Option<&ConfigValue>, right: Option<&ConfigValue>) -> bool {
    match (left, right) {
        (Some(ConfigValue::Scalar(left)), Some(right)) => right.values().last() == Some(left),
        (Some(left), Some(right)) => left.values() == right.values(),
        (None, None) => true,
        _ => false,
    }
}

fn snapshot_escaped(text: &str) -> String {
    // Display escaping alone conflates controls with literal escapes, hiding real drift from Git.
    escaped(&text.replace('\\', "\\\\"))
}

pub fn escaped(text: &str) -> String {
    text.chars()
        .flat_map(|c| {
            if c.is_control() {
                c.escape_default().collect::<Vec<_>>()
            } else {
                vec![c]
            }
        })
        .collect()
}

pub fn patterns(patterns: &[String]) -> Result<GlobSet> {
    let mut builder = GlobSetBuilder::new();
    for pattern in patterns {
        builder.add(
            Glob::new(&normalized_key(pattern)).map_err(|_| anyhow!("invalid Git key pattern"))?,
        );
    }
    Ok(builder.build()?)
}

pub struct FileEdit {
    pub path: PathBuf,
    before: Option<Vec<u8>>,
    after: Vec<u8>,
}

pub struct ChangeSet {
    pub files: Vec<FileEdit>,
    dependencies: Vec<(PathBuf, Option<Vec<u8>>)>,
    live_check: Option<(PathBuf, BTreeSet<String>)>,
}

impl ChangeSet {
    pub fn publish(self) -> Result<()> {
        // A stable order prevents two concurrent operations from waiting on each other's locks.
        let mut order: Vec<_> = self.files.iter().map(|file| &file.path).collect();
        order.sort();
        let mut locks = BTreeMap::new();
        for path in order {
            ensure!(
                !fs::symlink_metadata(path).is_ok_and(|metadata| metadata.file_type().is_symlink()),
                "refusing to replace symlink configuration {}",
                path.display()
            );
            locks.insert(path.clone(), IndexLock::acquire(path)?);
        }
        for (path, bytes) in &self.dependencies {
            ensure!(
                &read_bytes(path)? == bytes,
                "configuration changed during selection: {}; retry",
                path.display()
            );
        }
        if let Some((path, keys)) = &self.live_check {
            let (_, included) = read_live(path)?;
            ensure!(
                keys.is_disjoint(&included),
                "selected settings changed in an included config; retry"
            );
        }
        let mut published: Vec<&FileEdit> = Vec::new();
        for edit in &self.files {
            let lock = locks
                .get_mut(&edit.path)
                .context("missing publication lock")?;
            let result = match edit.before {
                Some(_) => lock.replace_while_locked(&edit.path, &edit.after),
                // A temporary file is private to its owner; a new file follows the umask,
                // or the other users of a shared repository cannot read it.
                None => fs::write(&edit.path, &edit.after).map_err(Into::into),
            };
            if let Err(error) = result {
                // Persist may succeed before a directory sync fails; include that file in rollback.
                if read_bytes(&edit.path).ok().flatten().as_deref() == Some(edit.after.as_slice()) {
                    published.push(edit);
                }
                let mut partial = Vec::new();
                for previous in published.into_iter().rev() {
                    let rollback = (|| -> Result<()> {
                        ensure!(
                            read_bytes(&previous.path)?.as_deref()
                                == Some(previous.after.as_slice()),
                            "file changed after publication"
                        );
                        if let Some(bytes) = &previous.before {
                            locks
                                .get_mut(&previous.path)
                                .context("missing rollback lock")?
                                .replace_while_locked(&previous.path, bytes)?;
                        } else {
                            fs::remove_file(&previous.path)?;
                        }
                        Ok(())
                    })();
                    if rollback.is_err() {
                        partial.push(previous.path.display().to_string());
                    }
                }
                if !partial.is_empty() {
                    bail!(
                        "publication failed; partial changes remain in {}: {error}",
                        partial.join(", ")
                    );
                }
                return Err(error)
                    .context("configuration publication failed; earlier changes restored");
            }
            published.push(edit);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::overlays::Repository;
    use rstest::rstest;

    fn fixture(
        descriptor: &str,
        extension: &str,
    ) -> (tempfile::TempDir, git2::Repository, Overlay) {
        let directory = tempfile::tempdir().unwrap();
        let repo = git2::Repository::init(directory.path().join("host")).unwrap();
        let root = directory.path().join("over");
        let overlay_root = root.join("ov");
        fs::create_dir_all(&overlay_root).unwrap();
        fs::write(overlay_root.join(format!("over.{extension}")), descriptor).unwrap();
        let overlay = Overlay::new(&Repository::new(root), &overlay_root).unwrap();
        (directory, repo, overlay)
    }

    #[rstest]
    #[case(
        "toml",
        "git = 'https://example.org/source'\ndescription = 'keep me'\n"
    )]
    #[case(
        "yaml",
        "git:\n  url: https://example.org/source\ndescription: keep me\n"
    )]
    #[case("toml", "description = 'keep me'\n[git.'.']\nurl = '../source'\n")]
    fn adding_repeated_values_round_trips_without_rewriting_unrelated_fields(
        #[case] extension: &str,
        #[case] descriptor: &str,
    ) {
        let (_directory, repo, overlay) = fixture(descriptor, extension);
        let mut config = repo.config().unwrap();
        for value in ["one", "two", "one"] {
            config.set_multivar("wipe.command", "a^", value).unwrap();
        }
        let snapshot = Snapshot::load(&overlay, ".", &repo, false).unwrap();
        let value = snapshot.live["wipe.command"].clone();
        snapshot
            .plan(
                &Edits::from([("wipe.command".into(), Some(value.clone()))]),
                false,
            )
            .unwrap()
            .publish()
            .unwrap();
        let snapshot = Snapshot::load(&overlay, ".", &repo, false).unwrap();
        assert_eq!(snapshot.desired["wipe.command"], value);
        assert_eq!(
            snapshot.diff_inputs(&BTreeSet::from(["wipe.command".into()])),
            (String::new(), String::new())
        );
        assert!(
            snapshot
                .plan(&Edits::from([("wipe.command".into(), Some(value))]), false)
                .unwrap()
                .files
                .is_empty()
        );
        let document = &snapshot.documents[0].value;
        assert_eq!(document["description"], "keep me");
        let entry = at(document, snapshot.documents[0].entry.as_ref().unwrap()).unwrap();
        assert_eq!(
            entry["url"],
            if descriptor.contains("../source") {
                "../source"
            } else {
                "https://example.org/source"
            }
        );
    }

    #[rstest]
    #[case("toml", "git = 'git@example.org:a.git'\ndescription = 'keep me'\n")]
    #[case("yaml", "git: git@example.org:a.git\ndescription: keep me\n")]
    #[case("yaml", "git:\n  url: git@example.org:a.git\ndescription: keep me\n")]
    #[case(
        "yaml",
        "git:\n  url: git@example.org:other.git\n  remotes:\n    origin:\n      url: git@example.org:a.git\ndescription: keep me\n"
    )]
    #[case(
        "yaml",
        "git:\n  url: git@example.org:other.git\n  remotes:\n    origin: git@example.org:a.git\ndescription: keep me\n"
    )]
    fn a_backported_origin_url_replaces_its_declaration_wherever_it_is_written(
        #[case] extension: &str,
        #[case] descriptor: &str,
    ) {
        let (_directory, _repo, overlay) = fixture(descriptor, extension);
        backport_remote_urls(
            &overlay,
            ".",
            &BTreeMap::from([("origin".into(), "https://example.org/a.git".into())]),
        )
        .unwrap()
        .publish()
        .unwrap();
        let written = fs::read_to_string(overlay.root.join(format!("over.{extension}"))).unwrap();
        assert!(written.contains("https://example.org/a.git"), "{written}");
        assert!(!written.contains("git@example.org:a.git"), "{written}");
        // Only the URL changes: the neighbouring declarations keep their place and value.
        assert!(written.contains("description"), "{written}");
        assert_eq!(
            written.contains("git@example.org:other.git"),
            descriptor.contains("git@example.org:other.git")
        );
    }

    #[test]
    fn a_backported_url_without_a_declaration_is_refused() {
        let (_directory, _repo, overlay) = fixture("git = 'https://example.org/a.git'", "toml");
        let error = backport_remote_urls(
            &overlay,
            ".",
            &BTreeMap::from([("upstream".into(), "https://example.org/b.git".into())]),
        )
        .err()
        .expect("an undeclared remote has nowhere to be recorded");
        assert!(error.to_string().contains("upstream"), "{error}");
    }

    #[test]
    fn set_and_remove_update_both_sides_while_keep_local_only_removes_the_declaration() {
        let (_directory, repo, overlay) = fixture("git = 'https://example.org/source'", "toml");
        let edits = Edits::from([(
            "wipe.command".into(),
            Some(ConfigValue::Multiple(vec![
                "first".into(),
                "first".into(),
                "last".into(),
            ])),
        )]);
        let snapshot = Snapshot::load(&overlay, ".", &repo, false).unwrap();
        snapshot.plan(&edits, true).unwrap().publish().unwrap();
        let snapshot = Snapshot::load(&overlay, ".", &repo, false).unwrap();
        assert_eq!(
            snapshot.live["wipe.command"],
            snapshot.desired["wipe.command"]
        );
        let removal = Edits::from([("wipe.command".into(), None)]);
        snapshot.plan(&removal, false).unwrap().publish().unwrap();
        let snapshot = Snapshot::load(&overlay, ".", &repo, false).unwrap();
        assert!(snapshot.live.contains_key("wipe.command"));
        assert!(!snapshot.desired.contains_key("wipe.command"));
        snapshot.plan(&edits, false).unwrap().publish().unwrap();
        Snapshot::load(&overlay, ".", &repo, false)
            .unwrap()
            .plan(&removal, true)
            .unwrap()
            .publish()
            .unwrap();
        assert!(repo.config().unwrap().get_string("wipe.command").is_err());
    }

    #[test]
    fn inherited_settings_are_edited_at_their_source_and_removal_does_not_reveal_ancestors() {
        let (directory, repo, _) = fixture(
            "[git_config]\nignore = ['child.*']\n[git]\nurl = 'https://example.org/source'\n[git.config.user]\nname = 'child'",
            "toml",
        );
        let root = directory.path().join("over");
        fs::write(root.join("over.toml"), "[git_config]\nignore = ['marker.*']\n[git.ov]\nurl = '../unchanged'\nconfig_ignore = ['worktrunk.*']\n[git.ov.config.user]\nname = 'parent'\nemail = 'parent@example.org'").unwrap();
        let overlay = Overlay::new(&Repository::new(root.clone()), &root.join("ov")).unwrap();
        let snapshot = Snapshot::load(&overlay, ".", &repo, false).unwrap();
        assert_eq!(snapshot.ignore, ["marker.*", "worktrunk.*", "child.*"]);
        let plan = snapshot
            .plan(
                &Edits::from([("user.email".into(), Some("new@example.org".into()))]),
                false,
            )
            .unwrap();
        assert_eq!(plan.files[0].path, root.join("over.toml"));
        plan.publish().unwrap();
        Snapshot::load(&overlay, ".", &repo, false)
            .unwrap()
            .plan(&Edits::from([("user.name".into(), None)]), false)
            .unwrap()
            .publish()
            .unwrap();
        let snapshot = Snapshot::load(&overlay, ".", &repo, false).unwrap();
        assert!(!snapshot.desired.contains_key("user.name"));
        assert_eq!(
            snapshot.desired["user.email"].scalar(),
            Some("new@example.org")
        );
        assert_eq!(
            snapshot.documents[0].value["git"]["ov"]["url"],
            "../unchanged"
        );
    }

    #[test]
    fn includes_are_not_imported_and_cannot_be_mutated_indirectly() {
        let (_directory, repo, overlay) = fixture("git = 'https://example.org/source'", "toml");
        fs::write(
            repo.path().join("included"),
            "[wipe]\ncommand = inherited\n[other]\nkey = keep\n",
        )
        .unwrap();
        let mut config = repo.config().unwrap();
        config.set_str("include.path", "included").unwrap();
        config.set_str("user.name", "local").unwrap();
        let snapshot = Snapshot::load(&overlay, ".", &repo, false).unwrap();
        assert!(!snapshot.live.contains_key("wipe.command"));
        assert_eq!(snapshot.live["user.name"].scalar(), Some("local"));
        assert!(
            snapshot
                .plan(
                    &Edits::from([("wipe.command".into(), Some("replacement".into()))]),
                    true
                )
                .is_err()
        );
        assert!(
            fs::read_to_string(repo.path().join("included"))
                .unwrap()
                .contains("inherited")
        );
    }

    #[test]
    fn conflicts_and_existing_locks_leave_every_file_unchanged() {
        let (_directory, repo, overlay) = fixture("git = 'https://example.org/source'", "toml");
        let edits = Edits::from([("user.name".into(), Some("new".into()))]);
        let snapshot = Snapshot::load(&overlay, ".", &repo, false).unwrap();
        let before = fs::read(&snapshot.documents[0].path).unwrap();
        let plan = snapshot.plan(&edits, true).unwrap();
        fs::write(repo.path().join("config.lock"), "held").unwrap();
        assert!(plan.publish().is_err());
        assert_eq!(fs::read(&snapshot.documents[0].path).unwrap(), before);
        fs::remove_file(repo.path().join("config.lock")).unwrap();
        let plan = snapshot.plan(&edits, true).unwrap();
        repo.config()
            .unwrap()
            .set_str("other.key", "concurrent")
            .unwrap();
        assert!(plan.publish().is_err());
        assert_eq!(fs::read(&snapshot.documents[0].path).unwrap(), before);
        assert_eq!(
            repo.config().unwrap().get_string("other.key").unwrap(),
            "concurrent"
        );
        assert!(
            !snapshot.documents[0]
                .path
                .with_extension("toml.lock")
                .exists()
        );
    }

    #[test]
    fn linked_worktree_private_config_never_changes_shared_config() {
        let (_directory, repo, overlay) = fixture(
            "[git]\nurl = 'https://example.org/source'\n[git.worktrees.feature]\nbranch = 'feature'",
            "toml",
        );
        let tree = repo
            .find_tree(repo.index().unwrap().write_tree().unwrap())
            .unwrap();
        let signature = git2::Signature::now("Test", "test@example.org").unwrap();
        let oid = repo
            .commit(Some("HEAD"), &signature, &signature, "initial", &tree, &[])
            .unwrap();
        repo.branch("feature", &repo.find_commit(oid).unwrap(), false)
            .unwrap();
        let branch = repo.find_reference("refs/heads/feature").unwrap();
        let mut options = git2::WorktreeAddOptions::new();
        options.reference(Some(&branch));
        let worktree = repo
            .worktree(
                "feature",
                &repo.workdir().unwrap().parent().unwrap().join("linked"),
                Some(&options),
            )
            .unwrap();
        repo.config()
            .unwrap()
            .set_bool("extensions.worktreeConfig", true)
            .unwrap();
        let linked = git2::Repository::open(worktree.path()).unwrap();
        let before = fs::read(repo.commondir().join("config")).unwrap();
        let snapshot = Snapshot::load(&overlay, ".", &linked, true).unwrap();
        snapshot
            .plan(
                &Edits::from([("user.name".into(), Some("private".into()))]),
                true,
            )
            .unwrap()
            .publish()
            .unwrap();
        assert_eq!(fs::read(repo.commondir().join("config")).unwrap(), before);
        let snapshot = Snapshot::load(&overlay, ".", &linked, true).unwrap();
        assert_eq!(snapshot.desired["user.name"].scalar(), Some("private"));
        assert_eq!(snapshot.live["user.name"].scalar(), Some("private"));
    }

    #[test]
    fn diff_is_directional_ordered_and_escapes_terminal_controls() {
        let (_directory, repo, overlay) = fixture(
            "[git]\nurl = 'https://example.org/source'\n[git.config]\n'wipe.command' = ['a', 'b']",
            "toml",
        );
        repo.config()
            .unwrap()
            .set_str("wipe.command", "\u{1b}[31m")
            .unwrap();
        let snapshot = Snapshot::load(&overlay, ".", &repo, false).unwrap();
        let (overlay, local) = snapshot.diff_inputs(&BTreeSet::from(["wipe.command".into()]));
        assert_eq!(overlay, "wipe.command = a\nwipe.command = b\n");
        assert_eq!(local, "wipe.command = \\u{1b}[31m\n");
        assert!(!local.contains('\u{1b}'));
    }

    #[test]
    fn equivalent_scalars_and_additive_push_refspecs_never_appear_as_diff_context() {
        let (_directory, repo, overlay) = fixture(
            "[git]\nurl = 'https://example.org/source'\n[git.config]\n'wipe.command' = 'last'\n[git.remotes.upstream]\nurl = 'https://example.org/upstream'\npush = 'refs/heads/main'",
            "toml",
        );
        let mut config = repo.config().unwrap();
        for value in ["earlier", "last"] {
            config.set_multivar("wipe.command", "a^", value).unwrap();
        }
        for value in ["refs/heads/main", "refs/heads/extra"] {
            config
                .set_multivar("remote.upstream.push", "a^", value)
                .unwrap();
        }
        let keys = BTreeSet::from(["wipe.command".into(), "remote.upstream.push".into()]);
        let snapshot = Snapshot::load(&overlay, ".", &repo, false).unwrap();
        assert_eq!(snapshot.diff_inputs(&keys), (String::new(), String::new()));
        config
            .set_multivar("wipe.command", ".*", "changed")
            .unwrap();
        let snapshot = Snapshot::load(&overlay, ".", &repo, false).unwrap();
        let (before, after) = snapshot.diff_inputs(&keys);
        assert_eq!(before, "wipe.command = last\n");
        assert!(!after.contains("remote.upstream"));
        assert!(after.contains("wipe.command = changed"));
    }

    #[test]
    fn repeated_values_apply_idempotently_and_reject_empty_lists() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("config");
        fs::write(&path, "").unwrap();
        let values = ConfigValue::Multiple(vec![
            "one".into(),
            "one".into(),
            "a^".into(),
            "a^".into(),
            "two".into(),
        ]);
        for _ in 0..2 {
            crate::document_edit::git::write(
                &path,
                BTreeMap::from([("wipe.command".into(), Some(values.clone()))]),
            )
            .unwrap();
        }
        assert_eq!(read_live(&path).unwrap().0["wipe.command"], values);
        assert!(
            crate::document_edit::git::write(
                &path,
                BTreeMap::from([(
                    "wipe.command".into(),
                    Some(ConfigValue::Multiple(Vec::new()))
                )])
            )
            .is_err()
        );
        assert_eq!(read_live(&path).unwrap().0["wipe.command"], values);
        assert!(serde_json::from_value::<GitConfig>(json!({"wipe.command": []})).is_err());
        assert!(serde_json::from_value::<GitConfig>(json!({"wipe.command": [1]})).is_err());
        let nested: GitConfig =
            serde_json::from_value(json!({"wipe": {"command": ["one", "two"]}})).unwrap();
        assert_eq!(nested.entries["wipe.command"].values(), ["one", "two"]);
    }

    #[test]
    fn publication_failure_restores_earlier_writes() {
        let directory = tempfile::tempdir().unwrap();
        let first = directory.path().join("first");
        let second = directory.path().join("second");
        fs::write(&first, "original").unwrap();
        // Replacing a directory fails after the first file was published, exercising rollback.
        fs::create_dir(&second).unwrap();
        let plan = ChangeSet {
            files: vec![
                FileEdit {
                    path: first.clone(),
                    before: Some(b"original".to_vec()),
                    after: b"replacement".to_vec(),
                },
                FileEdit {
                    path: second.clone(),
                    before: None,
                    after: b"failure".to_vec(),
                },
            ],
            dependencies: vec![(first.clone(), Some(b"original".to_vec()))],
            live_check: None,
        };
        assert!(
            plan.publish()
                .unwrap_err()
                .to_string()
                .contains("earlier changes restored")
        );
        assert_eq!(fs::read(first).unwrap(), b"original");
        assert!(second.is_dir());
        assert!(!directory.path().join("first.lock").exists());
        assert!(!directory.path().join("second.lock").exists());
    }

    #[test]
    fn patterns_follow_git_key_case_rules_instead_of_filesystem_path_rules() {
        let matcher = patterns(&["REMOTE.UpStream.*".into(), "WIPE.*".into()]).unwrap();
        assert!(matcher.is_match("remote.UpStream.url"));
        assert!(!matcher.is_match("remote.upstream.url"));
        assert!(matcher.is_match("wipe.some.nested.command"));
        assert!(patterns(&["[".into()]).is_err());
    }

    #[test]
    fn valueless_booleans_and_empty_values_are_not_confused_during_import() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("config");
        fs::write(&path, "[wipe]\nimplicit\nempty =\n").unwrap();
        let values = read_live(&path).unwrap().0;
        assert_eq!(values["wipe.implicit"].scalar(), Some("true"));
        assert_eq!(values["wipe.empty"].scalar(), Some(""));
    }
}
