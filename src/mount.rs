//! Recording a Git repository in an overlay, as `over git mount` does.
//!
//! Kept outside `cli/` because a checkout being applied or added to mounts the
//! repositories it finds too.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, anyhow, bail};
use choisir::SearchMode;
use noyalib::compat::serde_yaml as serde_yml;

use crate::actions::git::config::{GitConfig, GitRepoConfig, RemoteConfig, WorktreeEntry};
use crate::overlays::{self, Format, Overlay, Repository};
use crate::ui;
use crate::ui::prompt::Prompts;
use crate::ui::{emojis, style};
use crate::utils::short_path;

/// Get the main repository root directory.
///
/// For regular repos this is `workdir()`. For worktrees this resolves
/// back to the parent repo's root via `commondir().parent()`, since
/// the overlay config is keyed by the main repo path, not individual
/// worktree paths.
///
/// For bare repos (worktree workspace root), the root is
/// `path().parent()` – i.e. the parent of the `.git` directory.
/// This matches the convention used by `over` where bare repos are
/// cloned to `<path>/.git` with worktrees alongside.
pub fn main_repo_root(repo: &git2::Repository) -> Result<PathBuf> {
    if repo.is_worktree() {
        repo.commondir()
            .parent()
            .map(|p| p.to_path_buf())
            .ok_or_else(|| anyhow!("could not determine main repository root from worktree"))
    } else if repo.is_bare() {
        // Bare repo at worktree workspace root: <workspace>/.git
        repo.path()
            .parent()
            .map(|p| p.to_path_buf())
            .ok_or_else(|| anyhow!("could not determine workspace root from bare repository"))
    } else {
        repo.workdir()
            .map(|p| p.to_path_buf())
            .ok_or_else(|| anyhow!("could not determine repository root"))
    }
}

/// Write `over.overlay` to the repository's local git config.
pub fn set_overlay_config(repo: &git2::Repository, name: &str) -> Result<()> {
    crate::document_edit::git::write(
        &repo.commondir().join("config"),
        std::collections::BTreeMap::from([("over.overlay".into(), Some(name.to_owned().into()))]),
    )
}

/// How targets may be inspected targets while finding and validating its overlay.
#[derive(Clone, Copy, Default)]
pub struct Inspection {
    /// `--sudo` was given.
    pub sudo: bool,
    /// Nothing is written afterwards, so a `sudo` helper must start read-only.
    pub dry_run: bool,
}

/// Compute the relative path from the overlay's resolved target to the repo working directory.
///
/// For example, if the overlay target is `~` and the repo is at `~/projects/myapp`,
/// this returns `projects/myapp`.
pub fn repo_relative_path(
    over_repo: &Repository,
    overlay: &Overlay,
    root: &Path,
    repo_workdir: &Path,
    inspection: Inspection,
) -> Result<PathBuf> {
    let mut ctx = crate::exec::Context::builder()
        .read_only(true)
        .privileged_inspection(inspection.sudo)
        .root(root.to_path_buf())
        .repository(over_repo.clone())
        .overlay(overlay.clone())
        .build();
    // The invocation shares one helper, which must accept the writes of a real run.
    std::sync::Arc::make_mut(&mut ctx).writes_follow = inspection.sudo && !inspection.dry_run;
    let ctx = ctx.resolve_data()?;
    overlay
        .resolve_mappings(&ctx)?
        .logical_path_for(repo_workdir)
        .map_err(|error| {
            anyhow!(
                "repository {} is not under overlay target or mappings: {error}",
                repo_workdir.display()
            )
        })
}

/// Properties that can be exported from the local git repo to the overlay config.
#[derive(Debug, Clone)]
struct ExportableProperty {
    label: String,
    key: ExportKey,
}

#[derive(Debug, Clone)]
enum ExportKey {
    Url(String),
    Branch(String),
    Remote { name: String, config: RemoteConfig },
    Config { key: String, value: String },
    WorktreeConfig { key: String, value: String },
    Worktree,
    PerWorktreeConfig,
    Worktrees(HashMap<String, WorktreeEntry>),
}

/// Record `git_repo` in the overlay's `git:` entries and associate it with the overlay.
///
/// `interactive` asks which properties to export; otherwise the properties that
/// `over git mount` pre-selects are exported without a prompt.
pub(crate) async fn mount_repository(
    over_repo: &Repository,
    overlay: &overlays::Overlay,
    git_repo: &git2::Repository,
    root: &Path,
    interactive: bool,
    sudo: bool,
) -> Result<()> {
    let repo_root = main_repo_root(git_repo)?;
    // Compute relative path from overlay target to repo root (not worktree)
    let rel_path = repo_relative_path(
        over_repo,
        overlay,
        root,
        &repo_root,
        Inspection {
            sudo,
            dry_run: false,
        },
    )?;
    let rel_path_str = rel_path
        .to_str()
        .ok_or_else(|| anyhow!("repository path is not valid UTF-8"))?;

    ui::info(format!(
        "{} {} {} {} {}",
        emojis::LINK,
        style::white("Mounting"),
        style::repository(short_path(&repo_root.to_string_lossy())),
        style::white("to overlay"),
        style::overlay(&overlay.name),
    ));

    // ── Inspect local repo properties ────────────────────────────────────

    let mut exportable: Vec<ExportableProperty> = Vec::new();

    // Origin URL
    if let Ok(remote) = git_repo.find_remote("origin")
        && let Ok(url) = remote.url()
    {
        exportable.push(ExportableProperty {
            label: format!("origin url: {}", url),
            key: ExportKey::Url(url.to_string()),
        });
    }

    // Current branch
    if let Ok(head) = git_repo.head()
        && let Ok(branch) = head.shorthand()
    {
        exportable.push(ExportableProperty {
            label: format!("branch: {}", branch),
            key: ExportKey::Branch(branch.to_string()),
        });
    }

    // Other remotes (not origin)
    if let Ok(remotes) = git_repo.remotes() {
        for remote_name in remotes.iter().filter_map(|r| r.ok().flatten()) {
            if remote_name == "origin" {
                continue;
            }
            if let Ok(remote) = git_repo.find_remote(remote_name)
                && let Ok(url) = remote.url()
            {
                let fetch = remote
                    .get_refspec(0)
                    .and_then(|r| r.str().ok().map(|s| s.to_string()));
                exportable.push(ExportableProperty {
                    label: format!("remote {}: {}", remote_name, url),
                    key: ExportKey::Remote {
                        name: remote_name.to_string(),
                        config: RemoteConfig {
                            url: url.to_string(),
                            fetch,
                            push: None,
                            tagopt: None,
                            extras: HashMap::new(),
                        },
                    },
                });
            }
        }
    }

    // Local git config entries (user.*, core.*)
    if let Ok(mut config) = git_repo.config()
        && let Ok(snapshot) = config.snapshot()
    {
        for prefix in &["user.name", "user.email", "core.autocrlf", "core.eol"] {
            if let Ok(value) = snapshot.get_str(prefix) {
                exportable.push(ExportableProperty {
                    label: format!("config {}: {}", prefix, value),
                    key: ExportKey::Config {
                        key: prefix.to_string(),
                        value: value.to_string(),
                    },
                });
            }
        }
    }

    // Worktree mode detection (bare repo or linked worktree)
    if git_repo.is_bare() || git_repo.is_worktree() {
        exportable.push(ExportableProperty {
            label: "worktree: true".to_string(),
            key: ExportKey::Worktree,
        });

        // Detect existing named worktrees
        if let Ok(wt_names) = git_repo.worktrees() {
            let mut wt_map: HashMap<String, WorktreeEntry> = HashMap::new();
            for name in wt_names.iter().filter_map(|r| r.ok().flatten()) {
                // Resolve each worktree to its checked-out branch
                let branch =
                    resolve_worktree_branch(git_repo, name).unwrap_or_else(|| name.to_string());

                // Detect per-worktree config entries
                let wt_config = read_worktree_config(git_repo, name);

                wt_map.insert(
                    name.to_string(),
                    WorktreeEntry {
                        branch,
                        config: wt_config,
                    },
                );
            }
            if !wt_map.is_empty() {
                let names: Vec<String> = wt_map
                    .iter()
                    .map(|(n, e)| format!("{n}={}", e.branch))
                    .collect();
                exportable.push(ExportableProperty {
                    label: format!("worktrees: {}", names.join(", ")),
                    key: ExportKey::Worktrees(wt_map),
                });
            }
        }

        // Detect per_worktree_config (extensions.worktreeConfig)
        if let Ok(mut config) = git_repo.config()
            && let Ok(snapshot) = config.snapshot()
            && snapshot.get_str("extensions.worktreeConfig").is_ok()
        {
            exportable.push(ExportableProperty {
                label: "per_worktree_config: true".to_string(),
                key: ExportKey::PerWorktreeConfig,
            });

            // Read bare repo's config.worktree entries
            let wt_config_path = git_repo.path().join("config.worktree");
            if wt_config_path.exists()
                && let Ok(mut wt_cfg) = git2::Config::open(&wt_config_path)
                && let Ok(wt_snap) = wt_cfg.snapshot()
            {
                // Export worktree config entries (skip auto-managed core.bare)
                for key in &["core.sparseCheckout", "core.sparseCheckoutCone"] {
                    if let Ok(value) = wt_snap.get_str(key) {
                        exportable.push(ExportableProperty {
                            label: format!("worktree config {}: {}", key, value),
                            key: ExportKey::WorktreeConfig {
                                key: key.to_string(),
                                value: value.to_string(),
                            },
                        });
                    }
                }
            }
        }
    }

    // ── Check if overlay already has an entry for this repo ──────────────

    let existing_entry = overlay.git.as_ref().and_then(|git| git.get(rel_path_str));

    if let Some(existing) = existing_entry {
        ui::info(format!(
            "\n{} {} {}",
            emojis::PACKAGE,
            style::heading("Overlay already has a git entry for"),
            style::path(rel_path_str),
        ));
        ui::info(format!("  url: {}", style::repository(&existing.url)));
        if let Some(ref branch) = existing.branch {
            ui::info(format!("  branch: {branch}"));
        }
        if let Some(ref remotes) = existing.remotes {
            for (name, remote) in remotes {
                ui::info(format!(
                    "  remote {}: {}",
                    name,
                    style::repository(&remote.url)
                ));
            }
        }
        if let Some(ref config) = existing.config {
            for (key, value) in &config.entries {
                ui::info(format!("  config {key}: {value}"));
            }
        }
        if existing.per_worktree_config {
            ui::info("  per_worktree_config: true");
        }
        if let Some(ref wt_config) = existing.worktree_config {
            for (key, value) in &wt_config.entries {
                ui::info(format!("  worktree_config {key}: {value}"));
            }
        }
        ui::info("");
    }

    // ── Prompt user to select properties to export ───────────────────────

    if exportable.is_empty() {
        ui::info(format!(
            "{} {}",
            emojis::checkmark(),
            style::white("No exportable properties found in local repo"),
        ));
    } else {
        let labels: Vec<&str> = exportable.iter().map(|p| p.label.as_str()).collect();
        let defaults: Vec<bool> = exportable
            .iter()
            .map(|p| {
                matches!(
                    p.key,
                    ExportKey::Url(_)
                        | ExportKey::Branch(_)
                        | ExportKey::Worktree
                        | ExportKey::PerWorktreeConfig
                        | ExportKey::Worktrees(_)
                )
            })
            .collect();

        let default_indexes: Vec<usize> = defaults
            .iter()
            .enumerate()
            .filter_map(|(index, selected)| selected.then_some(index))
            .collect();
        let selections = if interactive {
            let prompts = Prompts::default();
            prompts
                .multi_select()
                .search(SearchMode::Typeahead)
                .with_prompt("Select properties to export to overlay config")
                .items(labels.iter().copied().enumerate())
                .defaults(&default_indexes)
                .interact()
                .map_err(|e| anyhow!("selection cancelled: {}", e))?
        } else {
            // Unattended mounting takes the properties `over git mount` pre-selects.
            default_indexes
        };

        if selections.is_empty() {
            ui::info(format!(
                "{} {}",
                emojis::checkmark(),
                style::white("No properties selected, skipping export"),
            ));
        } else {
            // Build the GitRepoConfig from selected properties
            let mut url = String::new();
            let mut branch: Option<String> = None;
            let mut remotes: HashMap<String, RemoteConfig> = HashMap::new();
            let mut config_entries = HashMap::new();
            let mut worktree_config_entries = HashMap::new();
            let mut worktree = false;
            let mut per_worktree_config = false;
            let mut worktrees: Option<HashMap<String, WorktreeEntry>> = None;

            // Start from existing entry if present
            if let Some(existing) = existing_entry {
                url = existing.url.clone();
                branch = existing.branch.clone();
                worktree = existing.worktree;
                per_worktree_config = existing.per_worktree_config;
                worktrees = existing.worktrees.clone();
                if let Some(ref r) = existing.remotes {
                    remotes = r.clone();
                }
                if let Some(ref c) = existing.config {
                    config_entries = c.entries.clone();
                }
                if let Some(ref c) = existing.worktree_config {
                    worktree_config_entries = c.entries.clone();
                }
            }

            for &idx in &selections {
                match &exportable[idx].key {
                    ExportKey::Url(u) => url = u.clone(),
                    ExportKey::Branch(b) => branch = Some(b.clone()),
                    ExportKey::Remote { name, config } => {
                        remotes.insert(name.clone(), config.clone());
                    }
                    ExportKey::Config { key, value } => {
                        config_entries.insert(key.clone(), value.clone().into());
                    }
                    ExportKey::WorktreeConfig { key, value } => {
                        worktree_config_entries.insert(key.clone(), value.clone().into());
                    }
                    ExportKey::Worktree => worktree = true,
                    ExportKey::PerWorktreeConfig => per_worktree_config = true,
                    ExportKey::Worktrees(wt) => worktrees = Some(wt.clone()),
                }
            }

            if url.is_empty() {
                bail!("no URL available for git entry; add an origin remote first");
            }

            let git_repo_config = GitRepoConfig {
                url,
                branch,
                tag: existing_entry.and_then(|e| e.tag.clone()),
                rev: existing_entry.and_then(|e| e.rev.clone()),
                recurse_submodules: existing_entry
                    .map(|e| e.recurse_submodules)
                    .unwrap_or(false),
                worktree,
                per_worktree_config,
                worktrees,
                remotes: if remotes.is_empty() {
                    None
                } else {
                    Some(remotes)
                },
                config: if config_entries.is_empty() {
                    None
                } else {
                    Some(GitConfig {
                        entries: config_entries,
                    })
                },
                worktree_config: if worktree_config_entries.is_empty() {
                    None
                } else {
                    Some(GitConfig {
                        entries: worktree_config_entries,
                    })
                },
            };

            // ── Update overlay descriptor ─────────────────────────────

            let overlay_root = overlay.root.clone();
            let rel_path_owned = rel_path_str.to_string();
            let git_repo_config_owned = git_repo_config.clone();
            tokio::task::spawn_blocking(move || {
                update_overlay_descriptor(&overlay_root, &rel_path_owned, &git_repo_config_owned)
            })
            .await??;

            ui::info(format!(
                "{} {} {} {} {}",
                emojis::SPARKLE,
                style::heading("Exported git config for"),
                style::path(rel_path_str),
                style::white_b("to overlay"),
                style::overlay(&overlay.name),
            ));
        }
    }

    // ── Write overlay name to git config ─────────────────────────────────

    set_overlay_config(git_repo, &overlay.name)?;
    ui::info(format!(
        "{} {} {}",
        emojis::checkmark(),
        style::key("Set over.overlay ="),
        style::overlay(&overlay.name),
    ));

    Ok(())
}

/// Find the overlay descriptor file in the given directory.
///
/// Probes for `over.{yml,yaml,toml}` and returns the path and format of
/// the first match found.  If none exists, defaults to `over.yaml`.
fn find_descriptor(overlay_root: &Path) -> (PathBuf, Format) {
    for ext in overlays::EXTENSIONS {
        let path = overlay_root.join(format!("{}.{}", overlays::BASENAME, ext));
        if path.exists() {
            let format = match *ext {
                "toml" => Format::Toml,
                _ => Format::Yaml,
            };
            return (path, format);
        }
    }
    // Default to YAML when no descriptor exists yet
    (
        overlay_root.join(format!("{}.yaml", overlays::BASENAME)),
        Format::Yaml,
    )
}

/// Build a git entry as a generic map suitable for both TOML and YAML serialization.
fn build_git_entry(config: &GitRepoConfig) -> serde_yml::Mapping {
    let mut entry = serde_yml::Mapping::new();
    entry.insert("url", serde_yml::Value::String(config.url.clone()));

    if let Some(ref branch) = config.branch {
        entry.insert("branch", serde_yml::Value::String(branch.clone()));
    }
    if let Some(ref tag) = config.tag {
        entry.insert("tag", serde_yml::Value::String(tag.clone()));
    }
    if let Some(ref rev) = config.rev {
        entry.insert("rev", serde_yml::Value::String(rev.clone()));
    }
    if config.recurse_submodules {
        entry.insert("recurse_submodules", serde_yml::Value::Bool(true));
    }
    if config.worktree {
        entry.insert("worktree", serde_yml::Value::Bool(true));
    }
    // Only emit per_worktree_config when it differs from the default
    // (default is true when worktree is true, false otherwise)
    if config.per_worktree_config != config.worktree {
        entry.insert(
            "per_worktree_config",
            serde_yml::Value::Bool(config.per_worktree_config),
        );
    }
    if let Some(ref worktrees) = config.worktrees {
        let mut wt = serde_yml::Mapping::new();
        for (name, wt_entry) in worktrees {
            if wt_entry.config.is_some() {
                // Detailed form: { branch: "...", config: { ... } }
                let mut wt_detail = serde_yml::Mapping::new();
                wt_detail.insert("branch", serde_yml::Value::String(wt_entry.branch.clone()));
                if let Some(ref wt_config) = wt_entry.config {
                    let mut config_map = serde_yml::Mapping::new();
                    for (key, value) in &wt_config.entries {
                        config_map.insert(
                            key.clone(),
                            serde_yml::to_value(value).expect("config values serialize"),
                        );
                    }
                    wt_detail.insert("config", serde_yml::Value::Mapping(config_map));
                }
                wt.insert(name.clone(), serde_yml::Value::Mapping(wt_detail));
            } else {
                // Simple form: just the branch name
                wt.insert(
                    name.clone(),
                    serde_yml::Value::String(wt_entry.branch.clone()),
                );
            }
        }
        entry.insert("worktrees", serde_yml::Value::Mapping(wt));
    }
    if let Some(ref remotes) = config.remotes {
        let mut remotes_map = serde_yml::Mapping::new();
        for (name, remote_cfg) in remotes {
            let mut remote_entry = serde_yml::Mapping::new();
            remote_entry.insert("url", serde_yml::Value::String(remote_cfg.url.clone()));
            if let Some(ref fetch) = remote_cfg.fetch {
                remote_entry.insert("fetch", serde_yml::Value::String(fetch.clone()));
            }
            if let Some(ref push) = remote_cfg.push {
                remote_entry.insert("push", serde_yml::Value::String(push.clone()));
            }
            if let Some(ref tagopt) = remote_cfg.tagopt {
                remote_entry.insert("tagopt", serde_yml::Value::String(tagopt.clone()));
            }
            for (k, v) in &remote_cfg.extras {
                remote_entry.insert(k.clone(), serde_yml::Value::String(v.clone()));
            }
            remotes_map.insert(name.clone(), serde_yml::Value::Mapping(remote_entry));
        }
        entry.insert("remotes", serde_yml::Value::Mapping(remotes_map));
    }
    if let Some(ref git_config) = config.config {
        let mut config_map = serde_yml::Mapping::new();
        for (key, value) in &git_config.entries {
            config_map.insert(
                key.clone(),
                serde_yml::to_value(value).expect("config values serialize"),
            );
        }
        entry.insert("config", serde_yml::Value::Mapping(config_map));
    }
    if let Some(ref wt_config) = config.worktree_config {
        let mut config_map = serde_yml::Mapping::new();
        for (key, value) in &wt_config.entries {
            config_map.insert(
                key.clone(),
                serde_yml::to_value(value).expect("config values serialize"),
            );
        }
        entry.insert("worktree_config", serde_yml::Value::Mapping(config_map));
    }
    entry
}

fn is_exported_git_field(key: &str) -> bool {
    matches!(
        key,
        "url"
            | "branch"
            | "tag"
            | "rev"
            | "recurse_submodules"
            | "worktree"
            | "per_worktree_config"
            | "worktrees"
            | "remotes"
            | "config"
            | "worktree_config"
    )
}

/// Read-modify-write the overlay descriptor to add/merge a git entry.
///
/// Detects the existing descriptor format (TOML or YAML) and writes
/// back in the same format to avoid creating a conflicting file.
fn update_overlay_descriptor(
    overlay_root: &Path,
    rel_path: &str,
    config: &GitRepoConfig,
) -> Result<()> {
    let (descriptor_path, format) = find_descriptor(overlay_root);

    match format {
        Format::Toml => update_descriptor_toml(&descriptor_path, rel_path, config),
        Format::Yaml => update_descriptor_yaml(&descriptor_path, rel_path, config),
    }
}

fn update_descriptor_toml(
    descriptor_path: &Path,
    rel_path: &str,
    config: &GitRepoConfig,
) -> Result<()> {
    let creating = !descriptor_path.exists();
    let content = if !creating {
        fs::read_to_string(descriptor_path).with_context(|| {
            format!(
                "cannot read {}",
                std::path::Path::new(&descriptor_path).display()
            )
        })?
    } else {
        String::new()
    };

    let mut doc: toml::Value = if content.is_empty() {
        toml::Value::Table(toml::map::Map::new())
    } else {
        toml::from_str(&content)
            .map_err(|e| anyhow!("failed to parse {}: {}", descriptor_path.display(), e))?
    };

    let before = serde_json::to_value(&doc)?;
    let table = doc
        .as_table_mut()
        .ok_or_else(|| anyhow!("{} root is not a table", descriptor_path.display()))?;

    if !table.contains_key("git") {
        table.insert("git".to_string(), toml::Value::Table(toml::map::Map::new()));
    }

    let git_table = table
        .get_mut("git")
        .and_then(|v| v.as_table_mut())
        .ok_or_else(|| anyhow!("git section is not a table"))?;

    // Convert serde_yml::Mapping → toml::Value::Table
    let yaml_entry = build_git_entry(config);
    let mut toml_entry = yaml_mapping_to_toml(&yaml_entry)?;
    // Export only owns exported properties, not source policy or extension fields.
    if let Some(existing) = git_table.get(rel_path).and_then(toml::Value::as_table) {
        for (key, value) in existing {
            if !is_exported_git_field(key) {
                toml_entry
                    .as_table_mut()
                    .expect("entry is a table")
                    .insert(key.clone(), value.clone());
            }
        }
    }
    git_table.insert(rel_path.to_string(), toml_entry);

    let output = crate::document_edit::reconcile(
        descriptor_path,
        &content,
        &before,
        &serde_json::to_value(&doc)?,
    )?;
    let output = if creating {
        Format::Toml.schema_header(crate::overlays::OVERLAY_SCHEMA_URL) + &output
    } else {
        output
    };
    if output != content || creating {
        fs::write(descriptor_path, output).with_context(|| {
            format!(
                "cannot write {}",
                std::path::Path::new(&descriptor_path).display()
            )
        })?;
    }

    Ok(())
}

fn update_descriptor_yaml(
    descriptor_path: &Path,
    rel_path: &str,
    config: &GitRepoConfig,
) -> Result<()> {
    let creating = !descriptor_path.exists();
    let content = if !creating {
        fs::read_to_string(descriptor_path).with_context(|| {
            format!(
                "cannot read {}",
                std::path::Path::new(&descriptor_path).display()
            )
        })?
    } else {
        String::new()
    };

    let mut doc: serde_yml::Value = if content.is_empty() {
        serde_yml::Value::Mapping(serde_yml::Mapping::new())
    } else {
        serde_yml::from_str(&content)
            .map_err(|e| anyhow!("failed to parse {}: {}", descriptor_path.display(), e))?
    };

    // A header-only YAML descriptor parses as null, but still accepts its first Git entry.
    if doc.is_null() {
        doc = serde_yml::Value::Mapping(serde_yml::Mapping::new());
    }
    let before = serde_json::to_value(&doc)?;
    let root = doc
        .as_mapping_mut()
        .ok_or_else(|| anyhow!("{} root is not a mapping", descriptor_path.display()))?;

    if !root.contains_key("git") {
        root.insert("git", serde_yml::Value::Mapping(serde_yml::Mapping::new()));
    }

    let git_map = root
        .get_mut("git")
        .and_then(|v| v.as_mapping_mut())
        .ok_or_else(|| anyhow!("git section is not a mapping"))?;

    let mut entry = build_git_entry(config);
    if let Some(existing) = git_map.get(rel_path).and_then(serde_yml::Value::as_mapping) {
        for (key, value) in existing {
            if !is_exported_git_field(key) {
                entry.insert(key.clone(), value.clone());
            }
        }
    }
    git_map.insert(rel_path.to_string(), serde_yml::Value::Mapping(entry));

    let output = crate::document_edit::reconcile(
        descriptor_path,
        &content,
        &before,
        &serde_json::to_value(&doc)?,
    )?;
    let output = if creating {
        Format::Yaml.schema_header(crate::overlays::OVERLAY_SCHEMA_URL) + &output
    } else {
        output
    };
    if output != content || creating {
        fs::write(descriptor_path, output).with_context(|| {
            format!(
                "cannot write {}",
                std::path::Path::new(&descriptor_path).display()
            )
        })?;
    }

    Ok(())
}

/// Convert a serde_yml::Mapping to a toml::Value::Table.
fn yaml_mapping_to_toml(mapping: &serde_yml::Mapping) -> Result<toml::Value> {
    let mut table = toml::map::Map::new();
    for (k, v) in mapping {
        let value = yaml_value_to_toml(v)?;
        table.insert(k.clone(), value);
    }
    Ok(toml::Value::Table(table))
}

fn yaml_value_to_toml(v: &serde_yml::Value) -> Result<toml::Value> {
    match v {
        serde_yml::Value::String(s) => Ok(toml::Value::String(s.clone())),
        serde_yml::Value::Bool(b) => Ok(toml::Value::Boolean(*b)),
        serde_yml::Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Ok(toml::Value::Integer(i))
            } else {
                Ok(toml::Value::Float(n.as_f64()))
            }
        }
        serde_yml::Value::Mapping(m) => yaml_mapping_to_toml(m),
        serde_yml::Value::Sequence(values) => Ok(toml::Value::Array(
            values
                .iter()
                .map(yaml_value_to_toml)
                .collect::<Result<_>>()?,
        )),
        _ => Err(anyhow!("unsupported value type in git entry")),
    }
}

/// Read per-worktree config entries from a named worktree's `config.worktree` file.
///
/// Looks for `.git/worktrees/<name>/config.worktree` and reads user-relevant
/// entries (skipping auto-managed keys like `core.bare`).  Returns `None` when
/// no config file exists or it contains no exportable entries.
fn read_worktree_config(repo: &git2::Repository, name: &str) -> Option<GitConfig> {
    let wt_config_path = repo
        .path()
        .join("worktrees")
        .join(name)
        .join("config.worktree");
    if !wt_config_path.exists() {
        return None;
    }
    let mut config = git2::Config::open(&wt_config_path).ok()?;
    let snap = config.snapshot().ok()?;
    let mut entries = HashMap::new();
    // Read known per-worktree config keys (skip auto-managed core.bare)
    for key in &[
        "user.name",
        "user.email",
        "core.sparseCheckout",
        "core.sparseCheckoutCone",
    ] {
        if let Ok(value) = snap.get_str(key) {
            entries.insert(key.to_string(), value.to_string().into());
        }
    }
    if entries.is_empty() {
        None
    } else {
        Some(GitConfig { entries })
    }
}

/// Resolve the branch checked out in a named worktree.
///
/// Opens the worktree by name, looks up its HEAD, and returns the
/// short branch name (e.g. `"main"`).  Returns `None` when the branch
/// cannot be determined (detached HEAD, pruned worktree, etc.).
fn resolve_worktree_branch(repo: &git2::Repository, name: &str) -> Option<String> {
    let wt = repo.find_worktree(name).ok()?;
    let wt_repo = git2::Repository::open_from_worktree(&wt).ok()?;
    let head = wt_repo.head().ok()?;
    head.shorthand().ok().map(|s| s.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actions::git::config::GitConfig;
    use assert_fs::TempDir;
    use assert_fs::prelude::*;
    use pretty_assertions::assert_eq;
    use std::collections::HashMap;

    // ── build_git_entry ─────────────────────────────────────────────────

    #[test]
    fn build_git_entry_with_url_only_produces_single_url_field() {
        let config = GitRepoConfig {
            url: "https://github.com/user/repo.git".into(),
            branch: None,
            tag: None,
            rev: None,
            recurse_submodules: false,
            worktree: false,
            per_worktree_config: false,
            worktrees: None,
            remotes: None,
            config: None,
            worktree_config: None,
        };
        let entry = build_git_entry(&config);
        assert_eq!(
            entry.get("url"),
            Some(&serde_yml::Value::String(
                "https://github.com/user/repo.git".into()
            )),
        );
        assert_eq!(entry.len(), 1);
    }

    #[test]
    fn build_git_entry_includes_branch_field() {
        let config = GitRepoConfig {
            url: "git@github.com:user/repo.git".into(),
            branch: Some("main".into()),
            tag: None,
            rev: None,
            recurse_submodules: false,
            worktree: false,
            per_worktree_config: false,
            worktrees: None,
            remotes: None,
            config: None,
            worktree_config: None,
        };
        let entry = build_git_entry(&config);
        assert_eq!(
            entry.get("branch"),
            Some(&serde_yml::Value::String("main".into())),
        );
    }

    #[test]
    fn build_git_entry_includes_tag_field() {
        let config = GitRepoConfig {
            url: "https://example.com/repo.git".into(),
            branch: None,
            tag: Some("v1.0.0".into()),
            rev: None,
            recurse_submodules: false,
            worktree: false,
            per_worktree_config: false,
            worktrees: None,
            remotes: None,
            config: None,
            worktree_config: None,
        };
        let entry = build_git_entry(&config);
        assert_eq!(
            entry.get("tag"),
            Some(&serde_yml::Value::String("v1.0.0".into())),
        );
    }

    #[test]
    fn build_git_entry_includes_rev_field() {
        let config = GitRepoConfig {
            url: "https://example.com/repo.git".into(),
            branch: None,
            tag: None,
            rev: Some("abc123".into()),
            recurse_submodules: false,
            worktree: false,
            per_worktree_config: false,
            worktrees: None,
            remotes: None,
            config: None,
            worktree_config: None,
        };
        let entry = build_git_entry(&config);
        assert_eq!(
            entry.get("rev"),
            Some(&serde_yml::Value::String("abc123".into())),
        );
    }

    #[test]
    fn build_git_entry_includes_recurse_submodules_flag() {
        let config = GitRepoConfig {
            url: "https://example.com/repo.git".into(),
            branch: None,
            tag: None,
            rev: None,
            recurse_submodules: true,
            worktree: false,
            per_worktree_config: false,
            worktrees: None,
            remotes: None,
            config: None,
            worktree_config: None,
        };
        let entry = build_git_entry(&config);
        assert_eq!(
            entry.get("recurse_submodules"),
            Some(&serde_yml::Value::Bool(true)),
        );
    }

    #[test]
    fn build_git_entry_includes_worktree_flag() {
        let config = GitRepoConfig {
            url: "https://example.com/repo.git".into(),
            branch: None,
            tag: None,
            rev: None,
            recurse_submodules: false,
            worktree: true,
            per_worktree_config: true,
            worktrees: None,
            remotes: None,
            config: None,
            worktree_config: None,
        };
        let entry = build_git_entry(&config);
        assert_eq!(entry.get("worktree"), Some(&serde_yml::Value::Bool(true)),);
    }

    #[test]
    fn build_git_entry_includes_worktrees_mapping() {
        let mut worktrees = HashMap::new();
        worktrees.insert(
            "feature".to_string(),
            WorktreeEntry {
                branch: "feature-branch".to_string(),
                config: None,
            },
        );
        let config = GitRepoConfig {
            url: "https://example.com/repo.git".into(),
            branch: None,
            tag: None,
            rev: None,
            recurse_submodules: false,
            worktree: false,
            per_worktree_config: false,
            worktrees: Some(worktrees),
            remotes: None,
            config: None,
            worktree_config: None,
        };
        let entry = build_git_entry(&config);
        let wt = entry.get("worktrees").unwrap().as_mapping().unwrap();
        assert_eq!(
            wt.get("feature"),
            Some(&serde_yml::Value::String("feature-branch".into())),
        );
    }

    #[test]
    fn build_git_entry_includes_remote_url_and_fetch() {
        let mut remotes = HashMap::new();
        remotes.insert(
            "upstream".into(),
            RemoteConfig {
                url: "https://github.com/upstream/repo.git".into(),
                fetch: Some("+refs/heads/*:refs/remotes/upstream/*".into()),
                push: None,
                tagopt: None,
                extras: HashMap::new(),
            },
        );
        let config = GitRepoConfig {
            url: "git@github.com:user/repo.git".into(),
            branch: Some("main".into()),
            tag: None,
            rev: None,
            recurse_submodules: false,
            worktree: false,
            per_worktree_config: false,
            worktrees: None,
            remotes: Some(remotes),
            config: None,
            worktree_config: None,
        };
        let entry = build_git_entry(&config);
        let remotes_map = entry.get("remotes").unwrap().as_mapping().unwrap();
        let upstream = remotes_map.get("upstream").unwrap().as_mapping().unwrap();
        assert_eq!(
            upstream.get("url"),
            Some(&serde_yml::Value::String(
                "https://github.com/upstream/repo.git".into()
            )),
        );
        assert_eq!(
            upstream.get("fetch"),
            Some(&serde_yml::Value::String(
                "+refs/heads/*:refs/remotes/upstream/*".into()
            )),
        );
    }

    #[test]
    fn build_git_entry_includes_config_entries() {
        let mut entries = HashMap::new();
        entries.insert("user.name".into(), "Test User".into());
        entries.insert("user.email".into(), "test@example.com".into());
        let config = GitRepoConfig {
            url: "git@github.com:user/repo.git".into(),
            branch: None,
            tag: None,
            rev: None,
            recurse_submodules: false,
            worktree: false,
            per_worktree_config: false,
            worktrees: None,
            remotes: None,
            config: Some(GitConfig { entries }),
            worktree_config: None,
        };
        let entry = build_git_entry(&config);
        let config_map = entry.get("config").unwrap().as_mapping().unwrap();
        assert_eq!(
            config_map.get("user.name"),
            Some(&serde_yml::Value::String("Test User".into())),
        );
        assert_eq!(
            config_map.get("user.email"),
            Some(&serde_yml::Value::String("test@example.com".into())),
        );
    }

    // ── yaml_value_to_toml / yaml_mapping_to_toml ───────────────────────

    #[test]
    fn yaml_string_converts_to_toml_string() {
        let v = serde_yml::Value::String("hello".into());
        assert_eq!(
            yaml_value_to_toml(&v).unwrap(),
            toml::Value::String("hello".into())
        );
    }

    #[test]
    fn yaml_bool_converts_to_toml_boolean() {
        let v = serde_yml::Value::Bool(true);
        assert_eq!(yaml_value_to_toml(&v).unwrap(), toml::Value::Boolean(true));
    }

    #[test]
    fn yaml_integer_converts_to_toml_integer() {
        let v = serde_yml::Value::Number(serde_yml::Number::from(42));
        assert_eq!(yaml_value_to_toml(&v).unwrap(), toml::Value::Integer(42));
    }

    #[test]
    fn yaml_float_converts_to_toml_float() {
        let v = serde_yml::Value::Number(serde_yml::Number::from(2.72));
        let result = yaml_value_to_toml(&v).unwrap();
        match result {
            toml::Value::Float(f) => assert!((f - 2.72).abs() < f64::EPSILON),
            _ => panic!("expected float"),
        }
    }

    #[test]
    fn yaml_mapping_converts_to_toml_table() {
        let mut m = serde_yml::Mapping::new();
        m.insert("key", serde_yml::Value::String("value".into()));
        let result = yaml_value_to_toml(&serde_yml::Value::Mapping(m)).unwrap();
        match result {
            toml::Value::Table(t) => {
                assert_eq!(t.get("key"), Some(&toml::Value::String("value".into())));
            }
            _ => panic!("expected table"),
        }
    }

    #[test]
    fn yaml_null_value_errors_converting_to_toml() {
        let v = serde_yml::Value::Null;
        assert!(yaml_value_to_toml(&v).is_err());
    }

    #[test]
    fn yaml_sequences_preserve_order_when_converted_to_toml() {
        let v = serde_yml::Value::Sequence(vec![serde_yml::Value::String("a".into())]);
        assert_eq!(
            yaml_value_to_toml(&v).unwrap(),
            toml::Value::Array(vec![toml::Value::String("a".into())])
        );
    }

    #[test]
    fn yaml_mapping_to_toml_preserves_nested_tables() {
        let mut inner = serde_yml::Mapping::new();
        inner.insert("nested_key", serde_yml::Value::Bool(true));
        let mut outer = serde_yml::Mapping::new();
        outer.insert("str", serde_yml::Value::String("hello".into()));
        outer.insert("inner", serde_yml::Value::Mapping(inner));

        let result = yaml_mapping_to_toml(&outer).unwrap();
        match result {
            toml::Value::Table(t) => {
                assert_eq!(t.get("str"), Some(&toml::Value::String("hello".into())));
                let inner_table = t.get("inner").unwrap().as_table().unwrap();
                assert_eq!(
                    inner_table.get("nested_key"),
                    Some(&toml::Value::Boolean(true))
                );
            }
            _ => panic!("expected table"),
        }
    }

    // ── find_descriptor ─────────────────────────────────────────────────

    #[test]
    fn find_descriptor_finds_over_yaml() {
        let td = TempDir::new().unwrap();
        td.child("over.yaml").write_str("target: ~").unwrap();
        let (path, format) = find_descriptor(td.path());
        assert_eq!(path, td.path().join("over.yaml"));
        assert!(matches!(format, Format::Yaml));
    }

    #[test]
    fn find_descriptor_finds_over_yml() {
        let td = TempDir::new().unwrap();
        td.child("over.yml").write_str("target: ~").unwrap();
        let (path, format) = find_descriptor(td.path());
        assert_eq!(path, td.path().join("over.yml"));
        assert!(matches!(format, Format::Yaml));
    }

    #[test]
    fn find_descriptor_finds_over_toml() {
        let td = TempDir::new().unwrap();
        td.child("over.toml").write_str("target = \"~\"").unwrap();
        let (path, format) = find_descriptor(td.path());
        assert_eq!(path, td.path().join("over.toml"));
        assert!(matches!(format, Format::Toml));
    }

    #[test]
    fn find_descriptor_defaults_to_over_yaml_when_missing() {
        let td = TempDir::new().unwrap();
        let (path, format) = find_descriptor(td.path());
        assert_eq!(path, td.path().join("over.yaml"));
        assert!(matches!(format, Format::Yaml));
    }

    // ── update_descriptor_yaml ──────────────────────────────────────────

    #[rstest::rstest]
    #[case(false)]
    #[case(true)]
    fn yaml_descriptors_accept_git_entries_when_missing_or_header_only(#[case] header_only: bool) {
        let td = TempDir::new().unwrap();
        let config = GitRepoConfig {
            url: "https://github.com/user/repo.git".into(),
            branch: Some("main".into()),
            tag: None,
            rev: None,
            recurse_submodules: false,
            worktree: false,
            per_worktree_config: false,
            worktrees: None,
            remotes: None,
            config: None,
            worktree_config: None,
        };
        let descriptor = td.path().join("over.yaml");
        if header_only {
            fs::write(&descriptor, "# $schema: ./overlay.json\n").unwrap();
        }
        update_descriptor_yaml(&descriptor, "projects/myapp", &config).unwrap();

        let content = fs::read_to_string(&descriptor).unwrap();
        if !header_only {
            assert!(content.starts_with(
                "# $schema: https://noirbizarre.github.io/over/schemas/overlay.json\n"
            ));
        }
        let parsed: serde_yml::Value = serde_yml::from_str(&content).unwrap();
        assert_eq!(
            parsed["git"]["projects/myapp"]["branch"].as_str(),
            Some("main")
        );
        assert!(content.contains("projects/myapp"));
        assert!(content.contains("https://github.com/user/repo.git"));
        assert!(content.contains("main"));
    }

    #[test]
    fn update_descriptor_yaml_preserves_existing_content_and_adds_entry() {
        let td = TempDir::new().unwrap();
        td.child("over.yaml")
            .write_str("target: ~\nuses:\n  - base\n")
            .unwrap();

        let config = GitRepoConfig {
            url: "git@github.com:user/repo.git".into(),
            branch: None,
            tag: None,
            rev: None,
            recurse_submodules: false,
            worktree: false,
            per_worktree_config: false,
            worktrees: None,
            remotes: None,
            config: None,
            worktree_config: None,
        };
        let descriptor = td.path().join("over.yaml");
        update_descriptor_yaml(&descriptor, "my/repo", &config).unwrap();

        let content = fs::read_to_string(&descriptor).unwrap();
        // Should preserve existing content
        assert!(content.contains("target"));
        assert!(content.contains("base"));
        // And add new git entry
        assert!(content.contains("my/repo"));
        assert!(content.contains("git@github.com:user/repo.git"));
    }

    // ── update_descriptor_toml ──────────────────────────────────────────

    #[test]
    fn update_descriptor_toml_creates_new_file_with_git_entry() {
        let td = TempDir::new().unwrap();
        let config = GitRepoConfig {
            url: "https://github.com/user/repo.git".into(),
            branch: Some("main".into()),
            tag: None,
            rev: None,
            recurse_submodules: false,
            worktree: false,
            per_worktree_config: false,
            worktrees: None,
            remotes: None,
            config: None,
            worktree_config: None,
        };
        let descriptor = td.path().join("over.toml");
        update_descriptor_toml(&descriptor, "projects/myapp", &config).unwrap();

        let content = fs::read_to_string(&descriptor).unwrap();
        assert!(
            content
                .starts_with("#:schema https://noirbizarre.github.io/over/schemas/overlay.json\n")
        );
        let parsed: toml::Value = toml::from_str(&content).unwrap();
        assert_eq!(
            parsed["git"]["projects/myapp"]["branch"].as_str(),
            Some("main")
        );
        assert!(content.contains("projects/myapp"));
        assert!(content.contains("https://github.com/user/repo.git"));
        assert!(content.contains("main"));
    }

    #[test]
    fn update_descriptor_toml_preserves_existing_content_and_adds_entry() {
        let td = TempDir::new().unwrap();
        td.child("over.toml")
            .write_str("target = \"~\"\nuses = [\"base\"]\n")
            .unwrap();

        let config = GitRepoConfig {
            url: "git@github.com:user/repo.git".into(),
            branch: None,
            tag: None,
            rev: None,
            recurse_submodules: false,
            worktree: false,
            per_worktree_config: false,
            worktrees: None,
            remotes: None,
            config: None,
            worktree_config: None,
        };
        let descriptor = td.path().join("over.toml");
        update_descriptor_toml(&descriptor, "my/repo", &config).unwrap();

        let content = fs::read_to_string(&descriptor).unwrap();
        // Should preserve existing content
        assert!(content.contains("target"));
        assert!(content.contains("base"));
        // And add new git entry
        assert!(content.contains("my/repo"));
        assert!(content.contains("git@github.com:user/repo.git"));
    }

    // ── update_overlay_descriptor (integration) ─────────────────────────

    #[rstest::rstest]
    #[case(
        "toml",
        "# schema\r\ntarget  = '~' # keep\r\n[git.'my/repo']\r\nconfig_ignore = ['private.*'] # policy\r\nurl  = 'old' # origin\r\n[other]\r\nvalue = 1"
    )]
    #[case(
        "yaml",
        "# schema\r\ntarget: '~' # keep\r\ngit:\r\n  my/repo:\r\n    config_ignore: ['private.*'] # policy\r\n    url: 'old' # origin\r\nother:\r\n  value: 1"
    )]
    fn exporting_a_repository_keeps_existing_formatting_and_source_policy(
        #[case] extension: &str,
        #[case] original: &str,
    ) {
        let td = TempDir::new().unwrap();
        let descriptor = td.path().join(format!("over.{extension}"));
        fs::write(&descriptor, original).unwrap();
        let config: GitRepoConfig = toml::from_str("url = 'new'").unwrap();
        update_overlay_descriptor(td.path(), "my/repo", &config).unwrap();
        let expected = original.replace("'old'", "'new'");
        assert_eq!(fs::read_to_string(&descriptor).unwrap(), expected);
        update_overlay_descriptor(td.path(), "my/repo", &config).unwrap();
        assert_eq!(fs::read_to_string(&descriptor).unwrap(), expected);
    }

    #[test]
    fn update_overlay_descriptor_detects_yaml_format() {
        let td = TempDir::new().unwrap();
        td.child("over.yaml").write_str("target: ~\n").unwrap();

        let config = GitRepoConfig {
            url: "https://example.com/repo.git".into(),
            branch: None,
            tag: None,
            rev: None,
            recurse_submodules: false,
            worktree: false,
            per_worktree_config: false,
            worktrees: None,
            remotes: None,
            config: None,
            worktree_config: None,
        };
        update_overlay_descriptor(td.path(), "my/path", &config).unwrap();

        let content = fs::read_to_string(td.path().join("over.yaml")).unwrap();
        assert!(content.contains("my/path"));
        assert!(content.contains("https://example.com/repo.git"));
    }

    #[test]
    fn update_overlay_descriptor_detects_toml_format() {
        let td = TempDir::new().unwrap();
        td.child("over.toml").write_str("target = \"~\"\n").unwrap();

        let config = GitRepoConfig {
            url: "https://example.com/repo.git".into(),
            branch: None,
            tag: None,
            rev: None,
            recurse_submodules: false,
            worktree: false,
            per_worktree_config: false,
            worktrees: None,
            remotes: None,
            config: None,
            worktree_config: None,
        };
        update_overlay_descriptor(td.path(), "my/path", &config).unwrap();

        let content = fs::read_to_string(td.path().join("over.toml")).unwrap();
        assert!(content.contains("my/path"));
        assert!(content.contains("https://example.com/repo.git"));
    }

    // ── build_git_entry: per_worktree_config differs from worktree ──────

    #[test]
    fn build_git_entry_includes_per_worktree_config_when_it_differs_from_worktree() {
        let config = GitRepoConfig {
            url: "https://example.com/repo.git".into(),
            branch: None,
            tag: None,
            rev: None,
            recurse_submodules: false,
            worktree: true,
            per_worktree_config: false, // differs from worktree=true
            worktrees: None,
            remotes: None,
            config: None,
            worktree_config: None,
        };
        let entry = build_git_entry(&config);
        assert_eq!(
            entry.get("per_worktree_config"),
            Some(&serde_yml::Value::Bool(false)),
        );
    }

    #[test]
    fn build_git_entry_omits_per_worktree_config_when_same_as_worktree() {
        // When per_worktree_config == worktree, the field should NOT appear
        let config = GitRepoConfig {
            url: "https://example.com/repo.git".into(),
            branch: None,
            tag: None,
            rev: None,
            recurse_submodules: false,
            worktree: true,
            per_worktree_config: true, // same as worktree
            worktrees: None,
            remotes: None,
            config: None,
            worktree_config: None,
        };
        let entry = build_git_entry(&config);
        assert_eq!(entry.get("per_worktree_config"), None,);
    }

    // ── build_git_entry: worktrees with config (detailed form) ──────────

    #[test]
    fn build_git_entry_includes_worktree_branch_and_config_in_detailed_form() {
        let mut wt_entries = HashMap::new();
        wt_entries.insert("user.email".to_string(), "dev@test.com".into());
        let mut worktrees = HashMap::new();
        worktrees.insert(
            "feat".to_string(),
            WorktreeEntry {
                branch: "feature".to_string(),
                config: Some(GitConfig {
                    entries: wt_entries,
                }),
            },
        );
        let config = GitRepoConfig {
            url: "https://example.com/repo.git".into(),
            branch: None,
            tag: None,
            rev: None,
            recurse_submodules: false,
            worktree: false,
            per_worktree_config: false,
            worktrees: Some(worktrees),
            remotes: None,
            config: None,
            worktree_config: None,
        };
        let entry = build_git_entry(&config);
        let wt = entry.get("worktrees").unwrap().as_mapping().unwrap();
        let feat = wt.get("feat").unwrap().as_mapping().unwrap();
        assert_eq!(
            feat.get("branch"),
            Some(&serde_yml::Value::String("feature".into())),
        );
        let cfg = feat.get("config").unwrap().as_mapping().unwrap();
        assert_eq!(
            cfg.get("user.email"),
            Some(&serde_yml::Value::String("dev@test.com".into())),
        );
    }

    // ── build_git_entry: remote with push ───────────────────────────────

    #[test]
    fn build_git_entry_includes_remote_push_url() {
        let mut remotes = HashMap::new();
        remotes.insert(
            "upstream".to_string(),
            RemoteConfig {
                url: "https://github.com/upstream/repo.git".into(),
                fetch: None,
                push: Some("+refs/heads/*:refs/heads/*".into()),
                tagopt: None,
                extras: HashMap::new(),
            },
        );
        let config = GitRepoConfig {
            url: "https://example.com/repo.git".into(),
            branch: None,
            tag: None,
            rev: None,
            recurse_submodules: false,
            worktree: false,
            per_worktree_config: false,
            worktrees: None,
            remotes: Some(remotes),
            config: None,
            worktree_config: None,
        };
        let entry = build_git_entry(&config);
        let remotes_map = entry.get("remotes").unwrap().as_mapping().unwrap();
        let upstream = remotes_map.get("upstream").unwrap().as_mapping().unwrap();
        assert_eq!(
            upstream.get("push"),
            Some(&serde_yml::Value::String(
                "+refs/heads/*:refs/heads/*".into()
            )),
        );
    }

    // ── build_git_entry: remote with tagopt ─────────────────────────────

    #[test]
    fn build_git_entry_includes_remote_tagopt() {
        let mut remotes = HashMap::new();
        remotes.insert(
            "upstream".to_string(),
            RemoteConfig {
                url: "https://github.com/upstream/repo.git".into(),
                fetch: None,
                push: None,
                tagopt: Some("--no-tags".into()),
                extras: HashMap::new(),
            },
        );
        let config = GitRepoConfig {
            url: "https://example.com/repo.git".into(),
            branch: None,
            tag: None,
            rev: None,
            recurse_submodules: false,
            worktree: false,
            per_worktree_config: false,
            worktrees: None,
            remotes: Some(remotes),
            config: None,
            worktree_config: None,
        };
        let entry = build_git_entry(&config);
        let remotes_map = entry.get("remotes").unwrap().as_mapping().unwrap();
        let upstream = remotes_map.get("upstream").unwrap().as_mapping().unwrap();
        assert_eq!(
            upstream.get("tagopt"),
            Some(&serde_yml::Value::String("--no-tags".into())),
        );
    }

    // ── build_git_entry: remote with extras ─────────────────────────────

    #[test]
    fn build_git_entry_includes_remote_extra_fields() {
        let mut extras = HashMap::new();
        extras.insert("prune".to_string(), "true".to_string());
        let mut remotes = HashMap::new();
        remotes.insert(
            "upstream".to_string(),
            RemoteConfig {
                url: "https://github.com/upstream/repo.git".into(),
                fetch: None,
                push: None,
                tagopt: None,
                extras,
            },
        );
        let config = GitRepoConfig {
            url: "https://example.com/repo.git".into(),
            branch: None,
            tag: None,
            rev: None,
            recurse_submodules: false,
            worktree: false,
            per_worktree_config: false,
            worktrees: None,
            remotes: Some(remotes),
            config: None,
            worktree_config: None,
        };
        let entry = build_git_entry(&config);
        let remotes_map = entry.get("remotes").unwrap().as_mapping().unwrap();
        let upstream = remotes_map.get("upstream").unwrap().as_mapping().unwrap();
        assert_eq!(
            upstream.get("prune"),
            Some(&serde_yml::Value::String("true".into())),
        );
    }

    // ── build_git_entry: worktree_config ────────────────────────────────

    #[test]
    fn build_git_entry_includes_worktree_config_entries() {
        let mut entries = HashMap::new();
        entries.insert("core.sparseCheckout".to_string(), "true".into());
        let config = GitRepoConfig {
            url: "https://example.com/repo.git".into(),
            branch: None,
            tag: None,
            rev: None,
            recurse_submodules: false,
            worktree: false,
            per_worktree_config: false,
            worktrees: None,
            remotes: None,
            config: None,
            worktree_config: Some(GitConfig { entries }),
        };
        let entry = build_git_entry(&config);
        let wt_cfg = entry.get("worktree_config").unwrap().as_mapping().unwrap();
        assert_eq!(
            wt_cfg.get("core.sparseCheckout"),
            Some(&serde_yml::Value::String("true".into())),
        );
    }

    // ── update_descriptor error paths ───────────────────────────────────

    #[test]
    fn update_descriptor_toml_errors_on_invalid_existing_content() {
        let td = TempDir::new().unwrap();
        td.child("over.toml")
            .write_str("not valid {{{{ toml")
            .unwrap();
        let config = GitRepoConfig {
            url: "https://example.com/repo.git".into(),
            branch: None,
            tag: None,
            rev: None,
            recurse_submodules: false,
            worktree: false,
            per_worktree_config: false,
            worktrees: None,
            remotes: None,
            config: None,
            worktree_config: None,
        };
        let result = update_descriptor_toml(&td.path().join("over.toml"), "my/path", &config);
        assert!(result.is_err());
    }

    #[test]
    fn update_descriptor_yaml_errors_on_invalid_existing_content() {
        let td = TempDir::new().unwrap();
        td.child("over.yaml")
            .write_str(":\n  :\n  - ][invalid")
            .unwrap();
        let config = GitRepoConfig {
            url: "https://example.com/repo.git".into(),
            branch: None,
            tag: None,
            rev: None,
            recurse_submodules: false,
            worktree: false,
            per_worktree_config: false,
            worktrees: None,
            remotes: None,
            config: None,
            worktree_config: None,
        };
        let result = update_descriptor_yaml(&td.path().join("over.yaml"), "my/path", &config);
        assert!(result.is_err());
    }

    // ── read_worktree_config ────────────────────────────────────────────

    #[test]
    fn read_worktree_config_returns_none_when_config_file_missing() {
        let td = TempDir::new().unwrap();
        let repo = git2::Repository::init(td.path()).unwrap();
        assert!(read_worktree_config(&repo, "nonexistent").is_none());
    }

    #[test]
    fn read_worktree_config_reads_entries_from_config_worktree_file() {
        let td = TempDir::new().unwrap();
        let repo = git2::Repository::init(td.path()).unwrap();

        // Create worktree config directory and file
        let wt_dir = td.path().join(".git/worktrees/myworktree");
        fs::create_dir_all(&wt_dir).unwrap();
        let config_path = wt_dir.join("config.worktree");
        let mut cfg = git2::Config::open(&config_path).unwrap();
        cfg.set_str("user.name", "WT Test").unwrap();
        cfg.set_str("user.email", "wt@test.com").unwrap();
        drop(cfg);

        let result = read_worktree_config(&repo, "myworktree");
        assert!(result.is_some());
        let git_config = result.unwrap();
        assert!(
            !git_config.entries.is_empty(),
            "Expected entries in worktree config"
        );
    }

    // ── resolve_worktree_branch ─────────────────────────────────────────

    #[test]
    fn resolve_worktree_branch_returns_none_for_unknown_worktree() {
        let td = TempDir::new().unwrap();
        let repo = git2::Repository::init(td.path()).unwrap();
        assert_eq!(resolve_worktree_branch(&repo, "nonexistent"), None);
    }
}
