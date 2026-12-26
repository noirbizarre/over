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
use serde_json::{Map, Value};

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
            let preferred = over_repo.preferred_format().unwrap_or_default();
            tokio::task::spawn_blocking(move || {
                update_overlay_descriptor(
                    &overlay_root,
                    &rel_path_owned,
                    &git_repo_config_owned,
                    preferred,
                )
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

/// Build a git entry as a generic map suitable for both TOML and YAML serialization.
fn build_git_entry(config: &GitRepoConfig) -> Map<String, Value> {
    let mut entry = Map::new();
    entry.insert("url".into(), Value::String(config.url.clone()));

    if let Some(ref branch) = config.branch {
        entry.insert("branch".into(), Value::String(branch.clone()));
    }
    if let Some(ref tag) = config.tag {
        entry.insert("tag".into(), Value::String(tag.clone()));
    }
    if let Some(ref rev) = config.rev {
        entry.insert("rev".into(), Value::String(rev.clone()));
    }
    if config.recurse_submodules {
        entry.insert("recurse_submodules".into(), Value::Bool(true));
    }
    if config.worktree {
        entry.insert("worktree".into(), Value::Bool(true));
    }
    // Only emit per_worktree_config when it differs from the default
    // (default is true when worktree is true, false otherwise)
    if config.per_worktree_config != config.worktree {
        entry.insert(
            "per_worktree_config".into(),
            Value::Bool(config.per_worktree_config),
        );
    }
    if let Some(ref worktrees) = config.worktrees {
        let mut wt = Map::new();
        for (name, wt_entry) in worktrees {
            if wt_entry.config.is_some() {
                // Detailed form: { branch: "...", config: { ... } }
                let mut wt_detail = Map::new();
                wt_detail.insert("branch".into(), Value::String(wt_entry.branch.clone()));
                if let Some(ref wt_config) = wt_entry.config {
                    let mut config_map = Map::new();
                    for (key, value) in &wt_config.entries {
                        config_map.insert(
                            key.clone(),
                            serde_json::to_value(value).expect("config values serialize"),
                        );
                    }
                    wt_detail.insert("config".into(), Value::Object(config_map));
                }
                wt.insert(name.clone(), Value::Object(wt_detail));
            } else {
                // Simple form: just the branch name
                wt.insert(name.clone(), Value::String(wt_entry.branch.clone()));
            }
        }
        entry.insert("worktrees".into(), Value::Object(wt));
    }
    if let Some(ref remotes) = config.remotes {
        let mut remotes_map = Map::new();
        for (name, remote_cfg) in remotes {
            let mut remote_entry = Map::new();
            remote_entry.insert("url".into(), Value::String(remote_cfg.url.clone()));
            if let Some(ref fetch) = remote_cfg.fetch {
                remote_entry.insert("fetch".into(), Value::String(fetch.clone()));
            }
            if let Some(ref push) = remote_cfg.push {
                remote_entry.insert("push".into(), Value::String(push.clone()));
            }
            if let Some(ref tagopt) = remote_cfg.tagopt {
                remote_entry.insert("tagopt".into(), Value::String(tagopt.clone()));
            }
            for (k, v) in &remote_cfg.extras {
                remote_entry.insert(k.clone(), Value::String(v.clone()));
            }
            remotes_map.insert(name.clone(), Value::Object(remote_entry));
        }
        entry.insert("remotes".into(), Value::Object(remotes_map));
    }
    if let Some(ref git_config) = config.config {
        let mut config_map = Map::new();
        for (key, value) in &git_config.entries {
            config_map.insert(
                key.clone(),
                serde_json::to_value(value).expect("config values serialize"),
            );
        }
        entry.insert("config".into(), Value::Object(config_map));
    }
    if let Some(ref wt_config) = config.worktree_config {
        let mut config_map = Map::new();
        for (key, value) in &wt_config.entries {
            config_map.insert(
                key.clone(),
                serde_json::to_value(value).expect("config values serialize"),
            );
        }
        entry.insert("worktree_config".into(), Value::Object(config_map));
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
/// The existing descriptor keeps its format, and a new one is written in `preferred`, as
/// `over new` and `over edit` do. An overlay with several is refused, as `over edit`
/// refuses it, rather than changing whichever comes first.
fn update_overlay_descriptor(
    overlay_root: &Path,
    rel_path: &str,
    config: &GitRepoConfig,
    preferred: Format,
) -> Result<()> {
    let existing = Repository::descriptor_in(overlay_root, "overlay")?;
    let creating = existing.is_none();
    let descriptor_path = existing.unwrap_or_else(|| {
        overlay_root.join(format!("{}.{}", overlays::BASENAME, preferred.extension()))
    });
    let format = match descriptor_path.extension() {
        Some(extension) if extension == "toml" => Format::Toml,
        _ => Format::Yaml,
    };
    let content = if creating {
        String::new()
    } else {
        fs::read_to_string(&descriptor_path)
            .with_context(|| format!("cannot read {}", descriptor_path.display()))?
    };

    let parse_error = || format!("failed to parse {}", descriptor_path.display());
    let before = match format {
        Format::Toml => serde_json::to_value(
            toml::from_str::<toml::Value>(&content).with_context(parse_error)?,
        )?,
        Format::Yaml if content.is_empty() => Value::Null,
        Format::Yaml => serde_json::to_value(
            serde_yml::from_str::<serde_yml::Value>(&content).with_context(parse_error)?,
        )?,
    };
    // A header-only YAML descriptor parses as null, but still accepts its first Git entry.
    let before = if before.is_null() {
        Value::Object(Map::new())
    } else {
        before
    };

    let mut after = before.clone();
    let git = after
        .as_object_mut()
        .ok_or_else(|| anyhow!("{} root is not a mapping", descriptor_path.display()))?
        .entry("git")
        .or_insert_with(|| Value::Object(Map::new()))
        .as_object_mut()
        .ok_or_else(|| anyhow!("git section is not a mapping"))?;
    let mut entry = build_git_entry(config);
    // Export only owns exported properties, not source policy or extension fields.
    if let Some(existing) = git.get(rel_path).and_then(Value::as_object) {
        for (key, value) in existing {
            if !is_exported_git_field(key) {
                entry.insert(key.clone(), value.clone());
            }
        }
    }
    git.insert(rel_path.to_string(), Value::Object(entry));

    let output = crate::document_edit::reconcile(&descriptor_path, &content, &before, &after)?;
    let output = if creating {
        format.schema_header(crate::overlays::OVERLAY_SCHEMA_URL) + &output
    } else {
        output
    };
    if output != content || creating {
        let expected = (!creating).then_some(content.as_bytes());
        crate::document_edit::publish(&descriptor_path, expected, output.as_bytes())?;
    }

    Ok(())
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
    use assert_fs::TempDir;
    use pretty_assertions::assert_eq;
    use rstest::rstest;
    use serde_json::json;

    fn config(yaml: &str) -> GitRepoConfig {
        serde_yml::from_str(yaml).unwrap()
    }

    #[rstest]
    #[case::only_the_url("url: u", json!({"url": "u"}))]
    #[case::the_default_per_worktree_config_is_omitted(
        "{url: u, worktree: true, per_worktree_config: true}",
        json!({"url": "u", "worktree": true})
    )]
    #[case::every_exported_field(
        "
        url: u
        branch: b
        tag: t
        rev: r
        recurse_submodules: true
        worktree: true
        per_worktree_config: false
        worktrees:
          plain: main
          detailed: {branch: dev, config: {user.email: d@example.com}}
        remotes:
          upstream: {url: v, fetch: f, push: p, tagopt: --no-tags, prune: 'true'}
        config: {user.name: Someone}
        worktree_config: {core.sparseCheckout: 'true'}
        ",
        json!({
            "url": "u", "branch": "b", "tag": "t", "rev": "r",
            "recurse_submodules": true, "worktree": true, "per_worktree_config": false,
            "worktrees": {
                "plain": "main",
                "detailed": {"branch": "dev", "config": {"user.email": "d@example.com"}},
            },
            "remotes": {
                "upstream": {
                    "url": "v", "fetch": "f", "push": "p", "tagopt": "--no-tags",
                    "prune": "true",
                },
            },
            "config": {"user.name": "Someone"},
            "worktree_config": {"core.sparseCheckout": "true"},
        })
    )]
    fn a_git_entry_carries_the_fields_that_differ_from_the_defaults(
        #[case] declared: &str,
        #[case] expected: Value,
    ) {
        assert_eq!(Value::Object(build_git_entry(&config(declared))), expected);
    }

    #[rstest]
    #[case::a_new_yaml_descriptor("over.yaml", None, &["# $schema: https://"])]
    #[case::a_new_toml_descriptor("over.toml", None, &["schema"])]
    #[case::a_header_only_yaml("over.yaml", Some("# $schema: ./o.json\n"), &["# $schema: ./o.json"])]
    #[case::an_existing_yaml(
        "over.yml",
        Some("target: ~\nuses:\n  - base\ngit:\n  my/repo:\n    url: old\n    extension: kept\n"),
        &["target", "base", "extension: kept"]
    )]
    #[case::an_existing_toml(
        "over.toml",
        Some("target = \"~\"\nuses = [\"base\"]\n"),
        &["target = \"~\"", "uses = [\"base\"]"]
    )]
    fn a_git_entry_is_written_to_the_existing_descriptor(
        #[case] name: &str,
        #[case] existing: Option<&str>,
        #[case] preserved: &[&str],
    ) {
        let td = TempDir::new().unwrap();
        let descriptor = td.path().join(name);
        if let Some(existing) = existing {
            fs::write(&descriptor, existing).unwrap();
        }
        let declared = config("{url: 'https://example.com/r.git', branch: main}");
        // Only a new descriptor takes the preferred format.
        let preferred = if existing.is_none() && name.ends_with(".yaml") {
            Format::Yaml
        } else {
            Format::Toml
        };

        update_overlay_descriptor(td.path(), "my/repo", &declared, preferred).unwrap();
        let content = fs::read_to_string(&descriptor).unwrap();
        for kept in preserved
            .iter()
            .chain(&["my/repo", "https://example.com/r.git"])
        {
            assert!(content.contains(kept), "{kept} is missing from {content}");
        }
        // Writing the same entry again changes nothing.
        update_overlay_descriptor(td.path(), "my/repo", &declared, preferred).unwrap();
        assert_eq!(fs::read_to_string(&descriptor).unwrap(), content);
    }

    #[rstest]
    #[case::invalid_toml(&[("over.toml", "not valid {{{{ toml")])]
    #[case::invalid_yaml(&[("over.yaml", ":\n  :\n  - ][invalid")])]
    #[case::several_descriptors(&[("over.yaml", "target: ~\n"), ("over.toml", "target = \"~\"\n")])]
    fn an_unusable_descriptor_is_an_error_and_stays_unchanged(#[case] files: &[(&str, &str)]) {
        let td = TempDir::new().unwrap();
        for (name, content) in files {
            fs::write(td.path().join(name), content).unwrap();
        }

        assert!(
            update_overlay_descriptor(td.path(), "r", &config("url: u"), Format::Toml).is_err()
        );

        for (name, content) in files {
            assert_eq!(fs::read_to_string(td.path().join(name)).unwrap(), *content);
        }
    }
}
