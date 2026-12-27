//! Inspect each source before merging so child descriptors cannot hide warnings.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use config::{Map, Value, ValueKind};

use crate::ui::rich::{Rich, Span, config_key, rich};

pub(crate) const OVERLAY_KEYS: &[&str] = &[
    "$schema",
    "crypt",
    "apply",
    "branch",
    "data",
    "host_overlay",
    "description",
    "exclude",
    "format",
    "git",
    "git_config",
    "hooks",
    "host",
    "mode",
    "overlays",
    "permissions",
    "repository",
    "rules",
    "secrets",
    "sync",
    "sudo",
    "target",
    "uses",
];
pub(super) const EVENTS: &[&str] = &[
    "install",
    "post-install",
    "post-clone",
    "post-init",
    "post-apply",
    "pre-sync",
    "post-sync",
];
pub(super) const HOOK_FIELDS: &[&str] = &["command", "env", "cwd", "when", "sudo"];
pub(super) const BUILTIN_HOOK_FIELDS: &[&str] = &[
    "builtin", "packages", "options", "env", "cwd", "when", "sudo",
];
pub(super) const HOMEBREW_HOOK_FIELDS: &[&str] = &[
    "builtin", "packages", "taps", "casks", "options", "env", "cwd", "when", "sudo",
];
pub(super) const FLATPAK_HOOK_FIELDS: &[&str] = &[
    "builtin", "packages", "remotes", "scope", "env", "cwd", "when", "sudo",
];
pub(super) const SYNC_FIELDS: &[&str] = &["default_to_host", "pull", "push"];
pub(super) const APPLY_FIELDS: &[&str] = &["default_to_host"];
pub(super) const SECRETS_FIELDS: &[&str] = &["commit_messages"];
pub(super) const COMMIT_MESSAGE_FIELDS: &[&str] = &["add", "replace", "remove", "rename"];
pub(super) const CRYPT_MESSAGE_FIELDS: &[&str] = &[
    "user_add",
    "user_delete",
    "user_revoke",
    "key_add",
    "key_detach",
    "key_revoke",
    "key_rotate",
    "migrate",
];
pub(super) const RULE_FIELDS: &[&str] = &[
    "path",
    "mode",
    "permissions",
    "sudo",
    "target",
    "template",
    "strip_extension",
];
pub(super) const WORKTREE_FIELDS: &[&str] = &["branch", "config"];
pub(super) const REPO_FIELDS: &[&str] = &[
    "url",
    "branch",
    "tag",
    "rev",
    "recurse_submodules",
    "worktree",
    "per_worktree_config",
    "worktrees",
    "remotes",
    "config",
    "config_ignore",
    "worktree_config",
];

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) struct Warning {
    pub file: PathBuf,
    pub message: Rich,
    pub hint: Rich,
}

/// Hint listing every key a descriptor accepts.
pub(crate) fn valid_keys_hint(valid: &[&str]) -> Rich {
    let mut parts = vec![Span::from("valid keys are: ")];
    for (index, name) in valid.iter().enumerate() {
        if index > 0 {
            parts.push(", ".into());
        }
        parts.push(config_key(name));
    }
    Rich::from_parts(parts)
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Reporter {
    collected: bool,
    warnings: Arc<Mutex<BTreeSet<Warning>>>,
}

impl Reporter {
    pub fn is_collecting(&self) -> bool {
        self.collected
    }

    pub fn collecting() -> Self {
        Self {
            collected: true,
            ..Self::default()
        }
    }

    pub fn report(&self, warnings: Vec<Warning>) {
        // Share only reporting state, not parsed descriptors: init rechecks must see file changes.
        let mut seen = crate::utils::lock_ignoring_poison(&self.warnings);
        for warning in warnings {
            if seen.insert(warning.clone()) && !self.collected {
                tracing::warn!(
                    "{}: {}; {}",
                    warning.file.display(),
                    warning.message.plain(),
                    warning.hint.plain()
                );
            }
        }
    }

    pub fn warnings(&self) -> Vec<Warning> {
        crate::utils::lock_ignoring_poison(&self.warnings)
            .iter()
            .cloned()
            .collect()
    }
}

pub(crate) fn descriptor_path(
    values: &Map<String, Value>,
    directory: &Path,
) -> anyhow::Result<PathBuf> {
    // Use the parser's selected source when several descriptor extensions coexist.
    let path = values
        .values()
        .find_map(|value| value.origin().map(PathBuf::from))
        .unwrap_or_else(|| directory.join("over"));
    super::mapping::absolute(&path)
}

/// Settings read from the repository-root descriptor only.
const ROOT_ONLY_KEYS: &[&str] = &[
    "apply",
    "crypt",
    "format",
    "host_overlay",
    "overlays",
    "repository",
    "secrets",
    "sync",
];

/// Warn about root settings declared below the root, where they have no effect.
pub(crate) fn root_only(values: &Map<String, Value>, file: &Path) -> Vec<Warning> {
    ROOT_ONLY_KEYS
        .iter()
        .filter(|key| values.contains_key(**key))
        .map(|key| Warning {
            file: file.to_path_buf(),
            message: rich!["root-only key ", config_key(key), " ignored"],
            hint: Rich::from("declare it in the repository-root descriptor"),
        })
        .collect()
}

pub(crate) fn normalize(values: &mut Map<String, Value>, file: &Path) -> Vec<Warning> {
    // Editor associations belong to this document and must not enter the inheritance cascade.
    values.remove("$schema");
    let mut warnings = Vec::new();
    fields(values, OVERLAY_KEYS, "", false, file, &mut warnings);
    for (key, value) in values {
        match key.as_str() {
            "secrets" | "crypt" => {
                if let ValueKind::Table(table) = &mut value.kind {
                    fields(table, SECRETS_FIELDS, key, false, file, &mut warnings);
                    if let Some(Value {
                        kind: ValueKind::Table(messages),
                        ..
                    }) = table.get_mut("commit_messages")
                    {
                        fields(
                            messages,
                            if key == "crypt" {
                                CRYPT_MESSAGE_FIELDS
                            } else {
                                COMMIT_MESSAGE_FIELDS
                            },
                            &format!("{key}.commit_messages"),
                            false,
                            file,
                            &mut warnings,
                        );
                    }
                }
            }
            "apply" => {
                if let ValueKind::Table(table) = &mut value.kind {
                    fields(table, APPLY_FIELDS, "apply", false, file, &mut warnings);
                }
            }
            "sync" => {
                if let ValueKind::Table(table) = &mut value.kind {
                    fields(table, SYNC_FIELDS, "sync", false, file, &mut warnings);
                }
            }
            "rules" => entries(value, |value, index| {
                if let ValueKind::Table(table) = &mut value.kind {
                    fields(
                        table,
                        RULE_FIELDS,
                        &format!("rules[{}]", index + 1),
                        false,
                        file,
                        &mut warnings,
                    );
                }
            }),
            "hooks" => {
                if let ValueKind::Table(events) = &mut value.kind {
                    fields(events, EVENTS, "hooks", true, file, &mut warnings);
                    for (event, hooks) in events {
                        entries(hooks, |hook, index| {
                            if let ValueKind::Table(table) = &mut hook.kind {
                                let builtin = table.get("builtin").and_then(|value| {
                                    if let ValueKind::String(name) = &value.kind {
                                        Some(name.clone())
                                    } else {
                                        None
                                    }
                                });
                                let mut recognized = match builtin.as_deref() {
                                    Some("homebrew") => HOMEBREW_HOOK_FIELDS.to_vec(),
                                    Some("flatpak") => FLATPAK_HOOK_FIELDS.to_vec(),
                                    _ if table.contains_key("builtin") => {
                                        BUILTIN_HOOK_FIELDS.to_vec()
                                    }
                                    _ => HOOK_FIELDS.to_vec(),
                                };
                                // Preserve both discriminators so malformed objects cannot become valid commands.
                                if table.contains_key("builtin") {
                                    recognized.push("command");
                                }
                                let location = format!("hooks.{event}[{}]", index + 1);
                                fields(table, &recognized, &location, true, file, &mut warnings);
                                if let Some(Value {
                                    kind: ValueKind::Table(options),
                                    ..
                                }) = table.get_mut("options")
                                {
                                    fields(
                                        options,
                                        crate::hooks::builtin::Builtin::option_fields(
                                            builtin.as_deref().unwrap_or_default(),
                                        ),
                                        &format!("{location}.options"),
                                        true,
                                        file,
                                        &mut warnings,
                                    );
                                }
                            }
                        });
                    }
                }
            }
            "git" => {
                if let ValueKind::Table(table) = &mut value.kind {
                    if table.contains_key("url") {
                        git_repo(table, "git", file, &mut warnings);
                    } else {
                        for (destination, repo) in table {
                            if let ValueKind::Table(table) = &mut repo.kind {
                                git_repo(table, &format!("git.{destination}"), file, &mut warnings);
                            }
                        }
                    }
                }
            }
            // Metadata, Git options, remote extras, and environment names are open namespaces.
            _ => {}
        }
    }
    warnings.sort();
    warnings
}

fn entries(value: &mut Value, mut visit: impl FnMut(&mut Value, usize)) {
    if let ValueKind::Array(entries) = &mut value.kind {
        for (index, entry) in entries.iter_mut().enumerate() {
            visit(entry, index);
        }
    }
}

fn git_repo(
    table: &mut Map<String, Value>,
    location: &str,
    file: &Path,
    warnings: &mut Vec<Warning>,
) {
    fields(table, REPO_FIELDS, location, false, file, warnings);
    if let Some(Value {
        kind: ValueKind::Table(worktrees),
        ..
    }) = table.get_mut("worktrees")
    {
        for (name, worktree) in worktrees {
            if let ValueKind::Table(table) = &mut worktree.kind {
                fields(
                    table,
                    WORKTREE_FIELDS,
                    &format!("{location}.worktrees.{name}"),
                    false,
                    file,
                    warnings,
                );
            }
        }
    }
}

fn fields(
    table: &mut Map<String, Value>,
    valid: &[&str],
    location: &str,
    redact: bool,
    file: &Path,
    warnings: &mut Vec<Warning>,
) {
    let mut ignored = 0;
    table.retain(|key, _| {
        if valid.contains(&key.as_str()) {
            return true;
        }
        ignored += 1;
        let suffix = if location.is_empty() {
            String::new()
        } else {
            format!(" in {location}")
        };
        // Hook keys themselves can contain secrets; neither diagnostics nor Debug may retain them.
        let message = if redact {
            Rich::from(format!(
                "unknown key ignored{suffix} (unknown field #{ignored})"
            ))
        } else {
            rich!["unknown key ", config_key(key), format!(" ignored{suffix}")]
        };
        let hint = if redact {
            valid_keys_hint(valid)
        } else if let Some(suggestion) = suggest_key(key, valid) {
            rich!["did you mean ", config_key(suggestion), "?"]
        } else {
            valid_keys_hint(valid)
        };
        warnings.push(Warning {
            file: file.into(),
            message,
            hint,
        });
        false
    });
}

pub(crate) fn suggest_key<'a>(unknown: &str, valid: &'a [&str]) -> Option<&'a str> {
    valid
        .iter()
        .copied()
        .map(|key| (key, edit_distance(unknown, key)))
        .filter(|(_, distance)| *distance <= 2.max(unknown.chars().count() * 2 / 5))
        .min_by_key(|(_, distance)| *distance)
        .map(|(key, _)| key)
}

pub(crate) fn edit_distance(a: &str, b: &str) -> usize {
    // Character-based rows keep non-ASCII unknown keys from distorting typo distances.
    let mut row: Vec<_> = (0..=b.chars().count()).collect();
    for (i, ac) in a.chars().enumerate() {
        let mut diagonal = row[0];
        row[0] = i + 1;
        for (j, bc) in b.chars().enumerate() {
            let previous = row[j + 1];
            row[j + 1] = (row[j] + 1)
                .min(previous + 1)
                .min(diagonal + usize::from(ac != bc));
            diagonal = previous;
        }
    }
    *row.last().expect("distance row always has an initial cell")
}

#[cfg(test)]
mod tests {
    use config::{File, FileFormat, Source};
    use rstest::rstest;

    use super::*;

    #[test]
    fn inline_schema_metadata_is_removed_without_unknown_key_warnings() {
        let mut values = File::from_str(
            "$schema: https://noirbizarre.github.io/over/schemas/config.json\ntarget: '~'\n",
            FileFormat::Yaml,
        )
        .collect()
        .unwrap();
        assert!(normalize(&mut values, Path::new("over.yaml")).is_empty());
        assert!(!values.contains_key("$schema"));
        assert_eq!(values["target"].clone().into_string().unwrap(), "~");
    }

    #[rstest]
    #[case("extra: {arbitrary: [1, 2]}", "`extra`")]
    #[case("apply: {extra: true}", "in apply")]
    #[case("rules: [{path: config, mode: checkout, extra: 1}]", "rules[1]")]
    #[case("rules: [{path: config, target: '~', extra: 1}]", "rules[1]")]
    #[case("git: {url: source, extra: 1}", "in git")]
    #[case("git: {vendor: {url: source, extra: 1}}", "git.vendor")]
    #[case(
        "git: {url: source, worktrees: {dev: {branch: main, extra: 1}}}",
        "git.worktrees.dev"
    )]
    #[case("hooks: {secret_sentinel: {arbitrary: true}}", "in hooks")]
    #[case(
        "hooks: {post-apply: [{command: ok, secret_sentinel: value}]}",
        "hooks.post-apply[1]"
    )]
    fn extras_are_removed_from_closed_schema_locations(
        #[case] source: &str,
        #[case] location: &str,
    ) {
        let mut values = File::from_str(source, FileFormat::Yaml).collect().unwrap();
        let warnings = normalize(&mut values, Path::new("over.yaml"));
        assert_eq!(warnings.len(), 1);
        assert!(
            warnings[0].message.plain().contains(location),
            "{warnings:?}"
        );
        assert!(!format!("{warnings:?}").contains("secret_sentinel"));
        assert!(normalize(&mut values, Path::new("over.yaml")).is_empty());
    }

    #[test]
    fn open_namespaces_preserve_arbitrary_consumer_keys() {
        let mut values = File::from_str(
            r#"
data: {custom: {field: value}}
hooks: {post-apply: [{command: ok, env: {CUSTOM: value}}]}
git:
  url: source
  config: {custom: {field: value}}
  worktree_config: {custom: value}
  remotes: {origin: {url: source, custom: value}}
  worktrees: {dev: {branch: main, config: {custom: value}}}
"#,
            FileFormat::Yaml,
        )
        .collect()
        .unwrap();
        let before = values.clone();
        assert!(normalize(&mut values, Path::new("over.yaml")).is_empty());
        assert_eq!(values, before);
    }

    #[rstest]
    #[case("name: injected", "`name`")]
    #[case("root: /injected", "`root`")]
    #[case("default_overlay: old", "`default_overlay`")]
    #[case("install: {old: value}", "`install`")]
    #[case("default: value", "`default`")]
    #[case("defaults: {old: value}", "`defaults`")]
    #[case("materialization: checkout", "`materialization`")]
    #[case("link_dirs: [config]", "`link_dirs`")]
    #[case(
        "rules: [{path: config, mode: checkout, materialization: old}]",
        "`materialization`"
    )]
    fn settings_over_does_not_accept_are_discarded_as_unknown_keys(
        #[case] source: &str,
        #[case] key: &str,
    ) {
        let mut values = File::from_str(source, FileFormat::Yaml).collect().unwrap();
        let warnings = normalize(&mut values, Path::new("over.yaml"));
        assert_eq!(warnings.len(), 1);
        let message = warnings[0].message.plain();
        assert!(message.contains("unknown key"), "{message}");
        assert!(message.contains(key), "{message}");
        assert!(normalize(&mut values, Path::new("over.yaml")).is_empty());
    }

    #[test]
    fn reporting_is_shared_across_clones_without_caching_configuration() {
        let reporter = Reporter::collecting();
        let warning = Warning {
            file: "over.yaml".into(),
            message: "unknown key ignored".into(),
            hint: "hint".into(),
        };
        reporter.report(vec![warning.clone()]);
        reporter.clone().report(vec![warning.clone()]);
        assert_eq!(reporter.warnings(), vec![warning]);
    }

    #[test]
    fn distinct_unknown_hook_keys_each_warn_without_retaining_their_names() {
        let mut values = File::from_str(
            "hooks: {secret_one: false, secret_two: 42}",
            FileFormat::Yaml,
        )
        .collect()
        .unwrap();
        let reporter = Reporter::collecting();
        reporter.report(normalize(&mut values, Path::new("over.yaml")));
        reporter.report(normalize(&mut values, Path::new("over.yaml")));
        let warnings = reporter.warnings();
        assert_eq!(warnings.len(), 2);
        assert!(!format!("{warnings:?}").contains("secret_"));
    }
}
