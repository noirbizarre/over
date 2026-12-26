use std::collections::HashMap;
use std::path::{Component, Path};

use serde::de::{self, MapAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};

/// Keep logical Git keys inside the overlay namespace before target routing.
pub(crate) fn validate_logical_key(key: &str) -> anyhow::Result<()> {
    anyhow::ensure!(
        !key.is_empty()
            && Path::new(key)
                .components()
                .all(|part| matches!(part, Component::Normal(_) | Component::CurDir)),
        "invalid Git logical key '{key}': use a relative path without traversal"
    );
    Ok(())
}

/// Worktree identifiers name both directories and Git administration entries.
pub(crate) fn validate_worktree_name(name: &str) -> anyhow::Result<()> {
    anyhow::ensure!(
        !name.is_empty()
            && !matches!(name, "." | "..")
            && !name.eq_ignore_ascii_case(".git")
            && !name.contains(['/', '\\', '\0', ':'])
            && Path::new(name).components().count() == 1
            && matches!(
                Path::new(name).components().next(),
                Some(Component::Normal(_))
            ),
        "invalid worktree name '{name}': declare a single directory name separately from its branch"
    );
    Ok(())
}

impl GitRepoConfig {
    pub(crate) fn validate_worktrees(&self) -> anyhow::Result<()> {
        for name in self.worktrees.iter().flat_map(|entries| entries.keys()) {
            validate_worktree_name(name)?;
        }
        Ok(())
    }
}

/// Configuration for a single git repository entry in an overlay.
///
/// Supports two forms:
/// - **Simple**: just a URL string (e.g. `".tmux/plugins/tpm" = "https://..."`)
/// - **Detailed**: an object with `url` and optional fields
#[derive(Debug, Serialize, Clone)]
#[serde(from = "AllGitRepoForms")]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct GitRepoConfig {
    /// The clone URL (required).
    pub url: String,
    /// Checkout a specific branch after cloning.
    pub branch: Option<String>,
    /// Checkout a specific tag after cloning.
    pub tag: Option<String>,
    /// Checkout a specific revision (commit SHA) after cloning.
    pub rev: Option<String>,
    /// Recursively initialize submodules when creating a fresh non-bare clone.
    /// Does not update existing repositories or initialize worktree-mode submodules.
    pub recurse_submodules: bool,
    /// Enable worktree mode: clone as bare repo with worktrees.
    /// When `true`, the default branch worktree is created automatically.
    pub worktree: bool,
    /// Enable per-worktree git configuration (`extensions.worktreeConfig`).
    ///
    /// When `true` (the default for worktree-mode repos), the following
    /// entries are auto-managed:
    /// - `.git/config`: `core.bare = false`, `extensions.worktreeConfig = true`
    /// - `.git/config.worktree`: `core.bare = true`
    ///
    /// Defaults to `true` when `worktree` is `true`.
    pub per_worktree_config: bool,
    /// Additional worktrees to create (name → branch or detailed config).
    /// Each entry creates a worktree directory alongside the bare `.git`.
    ///
    /// Supports two forms:
    /// - **Simple**: `"name" = "branch"` (just a branch name string)
    /// - **Detailed**: `{ branch = "...", config = { ... } }` with optional
    ///   per-worktree git config entries written to
    ///   `.git/worktrees/<name>/config.worktree`
    pub worktrees: Option<HashMap<String, WorktreeEntry>>,
    /// Extra remotes beyond origin (name → config).
    pub remotes: Option<HashMap<String, RemoteConfig>>,
    /// Arbitrary git config entries to set on the repository (`.git/config`).
    pub config: Option<GitConfig>,
    /// Worktree-level git config entries for the bare repository
    /// (`.git/config.worktree`).
    ///
    /// Only meaningful when `per_worktree_config` is `true`.
    /// These entries are written *in addition to* the auto-managed
    /// `core.bare = true`.
    pub worktree_config: Option<GitConfig>,
}

/// Lets test fixtures name only the fields they are about.
#[cfg(test)]
impl Default for GitRepoConfig {
    fn default() -> Self {
        Self::from(AllGitRepoForms::Simple(String::new()))
    }
}

impl<'de> Deserialize<'de> for GitRepoConfig {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let form = AllGitRepoForms::deserialize(deserializer)?;
        let config = Self::from(form);
        config.validate_worktrees().map_err(de::Error::custom)?;
        Ok(config)
    }
}

impl From<AllGitRepoForms> for GitRepoConfig {
    fn from(f: AllGitRepoForms) -> Self {
        match f {
            AllGitRepoForms::Simple(url) => Self {
                url,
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
            },
            AllGitRepoForms::Detailed {
                url,
                branch,
                tag,
                rev,
                recurse_submodules,
                worktree,
                per_worktree_config,
                worktrees,
                remotes,
                config,
                worktree_config,
                _config_ignore: _,
            } => {
                let is_worktree = worktree.unwrap_or_else(|| worktrees.is_some());
                Self {
                    url,
                    branch,
                    tag,
                    rev,
                    recurse_submodules: recurse_submodules.unwrap_or(false),
                    worktree: is_worktree,
                    per_worktree_config: per_worktree_config.unwrap_or(is_worktree),
                    worktrees,
                    remotes: remotes.map(|remotes| *remotes),
                    config: config.map(|c| *c),
                    worktree_config: worktree_config.map(|c| *c),
                }
            }
        }
    }
}

/// Intermediate enum for untagged deserialization of git repo entries.
#[derive(Debug, Deserialize)]
#[serde(untagged)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "schema", schemars(deny_unknown_fields))]
enum AllGitRepoForms {
    /// Just a URL string.
    Simple(String),
    /// Full object with `url` and optional fields.
    Detailed {
        url: String,
        branch: Option<String>,
        tag: Option<String>,
        rev: Option<String>,
        recurse_submodules: Option<bool>,
        worktree: Option<bool>,
        per_worktree_config: Option<bool>,
        worktrees: Option<HashMap<String, WorktreeEntry>>,
        #[expect(
            clippy::box_collection,
            reason = "Keep the transient untagged enum small while deserializing"
        )]
        remotes: Option<Box<HashMap<String, RemoteConfig>>>,
        config: Option<Box<GitConfig>>,
        worktree_config: Option<Box<GitConfig>>,
        // Import policy is source-scoped, not provisioned; retain it in source documents only.
        #[serde(rename = "config_ignore")]
        _config_ignore: Option<Vec<String>>,
    },
}

/// Configuration for a single named worktree.
///
/// Supports two forms:
/// - **Simple**: just a branch name string (e.g. `"feature-x" = "feature/x"`)
/// - **Detailed**: an object with `branch` and optional `config`
#[derive(Debug, Serialize, Clone)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "schema", schemars(with = "AllWorktreeEntryForms"))]
pub struct WorktreeEntry {
    /// The branch to check out in this worktree.
    pub branch: String,
    /// Optional per-worktree git config entries written to
    /// `.git/worktrees/<name>/config.worktree`.
    pub config: Option<GitConfig>,
}

impl<'de> Deserialize<'de> for WorktreeEntry {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let form = AllWorktreeEntryForms::deserialize(deserializer)?;
        Ok(Self::from(form))
    }
}

/// Intermediate enum for untagged deserialization of worktree entries.
#[derive(Debug, Deserialize)]
#[serde(untagged)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "schema", schemars(deny_unknown_fields))]
enum AllWorktreeEntryForms {
    /// Just a branch name string.
    Simple(String),
    /// Full object with `branch` and optional `config`.
    Detailed {
        branch: String,
        config: Option<Box<GitConfig>>,
    },
}

impl From<AllWorktreeEntryForms> for WorktreeEntry {
    fn from(f: AllWorktreeEntryForms) -> Self {
        match f {
            AllWorktreeEntryForms::Simple(branch) => Self {
                branch,
                config: None,
            },
            AllWorktreeEntryForms::Detailed { branch, config } => Self {
                branch,
                config: config.map(|c| *c),
            },
        }
    }
}

/// Configuration for a git remote.
///
/// Supports two forms:
/// - **Simple**: just the URL string (e.g. `other: git@github.com:other/repo.git`)
/// - **Detailed**: an object with `url` and optional settings
///
/// Known fields (`url`, `fetch`, `push`, `tagopt`) are typed.
/// Any additional keys are captured in `extras` to support tools that write
/// custom options (e.g. `git-delete-merged-branches` adding `dmb-*` keys).
#[derive(Debug, Serialize, Clone)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "schema", schemars(with = "AllRemoteConfigForms"))]
pub struct RemoteConfig {
    /// The remote URL (required).
    pub url: String,
    /// Custom fetch refspec (e.g. `+refs/heads/*:refs/remotes/upstream/*`).
    pub fetch: Option<String>,
    /// Custom push refspec.
    pub push: Option<String>,
    /// Tag fetching option (e.g. `--tags`, `--no-tags`).
    pub tagopt: Option<String>,
    /// Arbitrary additional remote config keys.
    #[serde(flatten)]
    pub extras: HashMap<String, String>,
}

impl<'de> Deserialize<'de> for RemoteConfig {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        Ok(Self::from(AllRemoteConfigForms::deserialize(deserializer)?))
    }
}

/// Intermediate enum for untagged deserialization of remote entries.
#[derive(Debug, Deserialize)]
#[serde(untagged)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
enum AllRemoteConfigForms {
    /// Just the remote URL.
    Simple(String),
    /// Full object with `url` and optional settings.
    Detailed {
        url: String,
        fetch: Option<String>,
        push: Option<String>,
        tagopt: Option<String>,
        /// Arbitrary additional remote config keys.
        #[serde(flatten)]
        extras: HashMap<String, String>,
    },
}

impl From<AllRemoteConfigForms> for RemoteConfig {
    fn from(f: AllRemoteConfigForms) -> Self {
        match f {
            AllRemoteConfigForms::Simple(url) => Self {
                url,
                fetch: None,
                push: None,
                tagopt: None,
                extras: HashMap::new(),
            },
            AllRemoteConfigForms::Detailed {
                url,
                fetch,
                push,
                tagopt,
                extras,
            } => Self {
                url,
                fetch,
                push,
                tagopt,
                extras,
            },
        }
    }
}

/// Arbitrary git config entries.
///
/// Supports two forms that can be mixed:
/// - **Flat dotted keys**: `"user.email" = "me@example.com"`
/// - **Nested sections**: `{ user: { email: "me@example.com" } }`
///
/// Leaf values may also be nonempty ordered string lists for repeated Git settings.
///
/// Internally flattened to dotted key → value pairs.
#[derive(Debug, Serialize, Clone)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(
    feature = "schema",
    schemars(schema_with = "crate::overlays::json_schema::git_config")
)]
pub struct GitConfig {
    pub entries: HashMap<String, ConfigValue>,
}

/// Scalars retain Git's last-value semantics; lists own the complete ordered multivar.
#[derive(Debug, Serialize, Deserialize, Clone, PartialEq, Eq)]
#[serde(untagged, try_from = "ConfigValueInput")]
pub enum ConfigValue {
    Scalar(String),
    Multiple(Vec<String>),
}

#[derive(Deserialize)]
#[serde(untagged)]
enum ConfigValueInput {
    Scalar(String),
    Multiple(Vec<String>),
}

impl TryFrom<ConfigValueInput> for ConfigValue {
    type Error = &'static str;

    fn try_from(input: ConfigValueInput) -> Result<Self, Self::Error> {
        match input {
            ConfigValueInput::Scalar(value) => Ok(Self::Scalar(value)),
            ConfigValueInput::Multiple(values) if !values.is_empty() => Ok(Self::Multiple(values)),
            ConfigValueInput::Multiple(_) => Err("git config value lists must not be empty"),
        }
    }
}

impl ConfigValue {
    pub fn values(&self) -> &[String] {
        match self {
            Self::Scalar(value) => std::slice::from_ref(value),
            Self::Multiple(values) => values,
        }
    }

    pub fn scalar(&self) -> Option<&str> {
        match self {
            Self::Scalar(value) => Some(value),
            Self::Multiple(_) => None,
        }
    }
}

impl From<String> for ConfigValue {
    fn from(value: String) -> Self {
        Self::Scalar(value)
    }
}

impl From<&str> for ConfigValue {
    fn from(value: &str) -> Self {
        Self::Scalar(value.to_owned())
    }
}

impl PartialEq<str> for ConfigValue {
    fn eq(&self, other: &str) -> bool {
        self.scalar() == Some(other)
    }
}

impl std::fmt::Display for ConfigValue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Scalar(value) => value.fmt(f),
            Self::Multiple(values) => write!(f, "{values:?}"),
        }
    }
}

impl<'de> Deserialize<'de> for GitConfig {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        deserializer.deserialize_map(GitConfigVisitor)
    }
}

struct GitConfigVisitor;

impl<'de> Visitor<'de> for GitConfigVisitor {
    type Value = GitConfig;

    fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
        formatter.write_str(
            "a map of dotted keys to values, or nested sections, \
             e.g. {\"user.email\": \"x\"} or {\"user\": {\"email\": \"x\"}}",
        )
    }

    fn visit_map<M>(self, mut access: M) -> Result<Self::Value, M::Error>
    where
        M: MapAccess<'de>,
    {
        let mut entries = HashMap::new();

        while let Some(key) = access.next_key::<String>()? {
            let value: GitConfigValue = access.next_value()?;
            match value {
                GitConfigValue::Leaf(v) => {
                    entries.insert(key, v);
                }
                GitConfigValue::Section(map) => {
                    for (sub_key, sub_value) in map {
                        match sub_value {
                            GitConfigValue::Leaf(v) => {
                                entries.insert(format!("{key}.{sub_key}"), v);
                            }
                            GitConfigValue::Section(inner) => {
                                for (inner_key, inner_value) in inner {
                                    match inner_value {
                                        GitConfigValue::Leaf(v) => {
                                            entries
                                                .insert(format!("{key}.{sub_key}.{inner_key}"), v);
                                        }
                                        GitConfigValue::Section(_) => {
                                            return Err(de::Error::custom(
                                                "git config nesting too deep (max 3 levels)",
                                            ));
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        if entries.iter().any(|(key, value)| {
            key.eq_ignore_ascii_case("over.overlay") && value.scalar().is_none()
        }) {
            return Err(de::Error::custom("over.overlay must be a scalar string"));
        }
        Ok(GitConfig { entries })
    }
}

/// A Git config node: a scalar/list leaf or a nested section map.
#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum GitConfigValue {
    Leaf(ConfigValue),
    Section(HashMap<String, GitConfigValue>),
}

/// The root path key used when a single git repo is cloned to the overlay root.
pub const ROOT_PATH: &str = ".";

/// All supported shapes for the `git` field in an overlay config.
///
/// Tried in order by serde's `#[serde(untagged)]`:
/// 1. **Single** – a bare URL string *or* an object with a `url` key
///    (both handled by [`GitRepoConfig`]'s own deserializer).
///    The repo is cloned to the overlay target root (path `"."`).
/// 2. **Map** – a map of destination paths to repo configs (current behaviour).
///
/// *Edge case*: `url` cannot be a destination path in the map form, because that
/// key selects the single-repository form and the other entries are ignored.
#[derive(Debug, Deserialize)]
#[serde(untagged)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub(crate) enum AllGitForms {
    /// A single repo config (string URL or detailed object).
    Single(Box<GitRepoConfig>),
    /// Map of `<path> → <repo config>`.
    // Source normalization selects a detailed repository whenever the url key exists.
    #[cfg_attr(feature = "schema", schemars(extend("not" = {"required": ["url"]})))]
    Map(HashMap<String, GitRepoConfig>),
}

impl From<AllGitForms> for HashMap<String, GitRepoConfig> {
    fn from(form: AllGitForms) -> Self {
        match form {
            AllGitForms::Single(config) => HashMap::from([(ROOT_PATH.to_string(), *config)]),
            AllGitForms::Map(m) => m,
        }
    }
}

/// Custom deserializer for `Option<HashMap<String, GitRepoConfig>>` that
/// accepts a plain URL string, a single repo object, or the traditional map.
///
/// Used via `#[serde(default, deserialize_with = "deserialize_git_field")]`.
pub fn deserialize_git_field<'de, D>(
    deserializer: D,
) -> Result<Option<HashMap<String, GitRepoConfig>>, D::Error>
where
    D: Deserializer<'de>,
{
    Option::<AllGitForms>::deserialize(deserializer).map(|opt| opt.map(Into::into))
}

#[cfg(test)]
mod tests {
    #[rstest::rstest]
    #[case(".", true)]
    #[case("plugins/release..old", true)]
    #[case("../outside", false)]
    #[case("plugins/../outside", false)]
    #[case("/outside", false)]
    #[case("", false)]
    fn git_logical_keys_reject_escape_components_not_dot_substrings(
        #[case] key: &str,
        #[case] valid: bool,
    ) {
        assert_eq!(super::validate_logical_key(key).is_ok(), valid);
    }

    use noyalib::compat::serde_yaml as serde_yml;
    use pretty_assertions::assert_eq;
    use rstest::rstest;

    use super::*;

    // ── Simple form ──────────────────────────────────────────────────────

    #[test]
    fn bare_url_string_deserializes_with_all_optional_fields_defaulted() {
        let yaml = r#""https://github.com/user/repo.git""#;
        let cfg: GitRepoConfig = serde_yml::from_str(yaml).unwrap();
        assert_eq!(cfg.url, "https://github.com/user/repo.git");
        assert_eq!(cfg.branch, None);
        assert_eq!(cfg.tag, None);
        assert_eq!(cfg.rev, None);
        assert!(!cfg.recurse_submodules);
        assert!(!cfg.worktree);
        assert!(cfg.worktrees.is_none());
        assert!(cfg.remotes.is_none());
        assert!(cfg.config.is_none());
    }

    // ── Detailed form ────────────────────────────────────────────────────

    #[rstest]
    #[case::yaml(
        "yaml",
        r#"
url: "git@github.com:user/repo.git"
branch: main
recurse_submodules: true
"#
    )]
    #[case::toml(
        "toml",
        r#"
url = "git@github.com:user/repo.git"
branch = "main"
recurse_submodules = true
"#
    )]
    fn detailed_form_parses_branch_and_recurse_submodules(
        #[case] format: &str,
        #[case] input: &str,
    ) {
        let cfg: GitRepoConfig = match format {
            "yaml" => serde_yml::from_str(input).unwrap(),
            "toml" => toml::from_str(input).unwrap(),
            _ => unreachable!(),
        };
        assert_eq!(cfg.url, "git@github.com:user/repo.git");
        assert_eq!(cfg.branch.as_deref(), Some("main"));
        assert!(cfg.recurse_submodules);
        assert!(!cfg.worktree);
    }

    #[test]
    fn detailed_form_parses_tag() {
        let yaml = r#"
url: "https://github.com/user/repo.git"
tag: "v1.0.0"
"#;
        let cfg: GitRepoConfig = serde_yml::from_str(yaml).unwrap();
        assert_eq!(cfg.tag.as_deref(), Some("v1.0.0"));
    }

    #[test]
    fn detailed_form_parses_rev() {
        let yaml = r#"
url: "https://github.com/user/repo.git"
rev: "abc123"
"#;
        let cfg: GitRepoConfig = serde_yml::from_str(yaml).unwrap();
        assert_eq!(cfg.rev.as_deref(), Some("abc123"));
    }

    // ── Worktree form ────────────────────────────────────────────────────

    #[test]
    fn explicit_worktree_true_enables_worktree_without_named_worktrees() {
        let yaml = r#"
url: "git@github.com:user/repo.git"
worktree: true
"#;
        let cfg: GitRepoConfig = serde_yml::from_str(yaml).unwrap();
        assert!(cfg.worktree);
        assert!(cfg.worktrees.is_none());
    }

    #[test]
    fn named_worktrees_auto_enable_worktree_and_per_worktree_config() {
        let yaml = r#"
url: "git@github.com:user/repo.git"
worktrees:
  feature-x: "feature/x"
  hotfix: "hotfix/123"
"#;
        let cfg: GitRepoConfig = serde_yml::from_str(yaml).unwrap();
        // worktree auto-enabled when worktrees are listed
        assert!(cfg.worktree);
        // per_worktree_config auto-enabled when worktree is true
        assert!(cfg.per_worktree_config);
        let wts = cfg.worktrees.unwrap();
        assert_eq!(wts.get("feature-x").unwrap().branch, "feature/x");
        assert_eq!(wts.get("hotfix").unwrap().branch, "hotfix/123");
    }

    #[test]
    fn explicit_worktree_false_overrides_auto_enable_from_named_worktrees() {
        let yaml = r#"
url: "git@github.com:user/repo.git"
worktree: false
worktrees:
  feature-x: "feature/x"
"#;
        let cfg: GitRepoConfig = serde_yml::from_str(yaml).unwrap();
        // explicit worktree: false disables auto default-branch worktree
        assert!(!cfg.worktree);
        // per_worktree_config follows worktree value
        assert!(!cfg.per_worktree_config);
        assert!(cfg.worktrees.is_some());
    }

    // ── Remotes ──────────────────────────────────────────────────────────

    #[test]
    fn remotes_parse_url_fetch_push_and_tagopt() {
        let yaml = r#"
url: "git@github.com:user/repo.git"
remotes:
  upstream:
    url: "git@github.com:upstream/repo.git"
    fetch: "+refs/heads/*:refs/remotes/upstream/*"
    push: "refs/heads/main"
    tagopt: "--tags"
  fork:
    url: "git@github.com:fork/repo.git"
"#;
        let cfg: GitRepoConfig = serde_yml::from_str(yaml).unwrap();
        let remotes = cfg.remotes.unwrap();
        assert_eq!(remotes.len(), 2);

        let upstream = &remotes["upstream"];
        assert_eq!(upstream.url, "git@github.com:upstream/repo.git");
        assert_eq!(
            upstream.fetch.as_deref(),
            Some("+refs/heads/*:refs/remotes/upstream/*")
        );
        assert_eq!(upstream.push.as_deref(), Some("refs/heads/main"));
        assert_eq!(upstream.tagopt.as_deref(), Some("--tags"));

        let fork = &remotes["fork"];
        assert_eq!(fork.url, "git@github.com:fork/repo.git");
        assert!(fork.fetch.is_none());
    }

    #[test]
    fn a_remote_declared_as_a_url_string_has_no_other_settings() {
        let yaml = r#"
url: "git@github.com:org/repo.git"
remotes:
  other: "git@github.com:other/repo.git"
  detailed:
    url: "git@github.com:detailed/repo.git"
    push: "refs/heads/main"
"#;
        let cfg: GitRepoConfig = serde_yml::from_str(yaml).unwrap();
        let remotes = cfg.remotes.unwrap();

        let other = &remotes["other"];
        assert_eq!(other.url, "git@github.com:other/repo.git");
        assert!(other.fetch.is_none());
        assert!(other.push.is_none());
        assert!(other.tagopt.is_none());
        assert!(other.extras.is_empty());

        assert_eq!(remotes["detailed"].push.as_deref(), Some("refs/heads/main"));
    }

    #[test]
    fn a_remote_declared_as_a_url_string_parses_from_toml() {
        let toml = "url = 'git@github.com:org/repo.git'\n[remotes]\nother = 'git@github.com:other/repo.git'\n";
        let cfg: GitRepoConfig = toml::from_str(toml).unwrap();
        assert_eq!(
            cfg.remotes.unwrap()["other"].url,
            "git@github.com:other/repo.git"
        );
    }

    #[test]
    fn a_remote_object_without_a_url_is_rejected() {
        let yaml = "url: x\nremotes:\n  other:\n    push: refs/heads/main\n";
        assert!(serde_yml::from_str::<GitRepoConfig>(yaml).is_err());
    }

    #[test]
    fn remote_unknown_keys_are_captured_in_extras() {
        let yaml = r#"
url: "git@github.com:user/repo.git"
remotes:
  upstream:
    url: "git@github.com:upstream/repo.git"
    dmb-hierarchical-branch-names: "true"
    dmb-protected-branches: "main,develop"
"#;
        let cfg: GitRepoConfig = serde_yml::from_str(yaml).unwrap();
        let upstream = &cfg.remotes.unwrap()["upstream"];
        assert_eq!(
            upstream
                .extras
                .get("dmb-hierarchical-branch-names")
                .unwrap(),
            "true"
        );
        assert_eq!(
            upstream.extras.get("dmb-protected-branches").unwrap(),
            "main,develop"
        );
    }

    // ── Git config ───────────────────────────────────────────────────────

    #[test]
    fn git_config_flat_dotted_keys_map_directly_to_entries() {
        let yaml = r#"
url: "git@github.com:user/repo.git"
config:
  user.email: "work@example.com"
  core.autocrlf: "true"
"#;
        let cfg: GitRepoConfig = serde_yml::from_str(yaml).unwrap();
        let config = cfg.config.unwrap();
        assert_eq!(
            config.entries.get("user.email").unwrap(),
            "work@example.com"
        );
        assert_eq!(config.entries.get("core.autocrlf").unwrap(), "true");
    }

    #[test]
    fn git_config_nested_sections_flatten_to_dotted_keys() {
        let yaml = r#"
url: "git@github.com:user/repo.git"
config:
  user:
    email: "work@example.com"
    name: "Work User"
  core:
    autocrlf: "true"
"#;
        let cfg: GitRepoConfig = serde_yml::from_str(yaml).unwrap();
        let config = cfg.config.unwrap();
        assert_eq!(
            config.entries.get("user.email").unwrap(),
            "work@example.com"
        );
        assert_eq!(config.entries.get("user.name").unwrap(), "Work User");
        assert_eq!(config.entries.get("core.autocrlf").unwrap(), "true");
    }

    #[test]
    fn git_config_mixed_flat_and_nested_keys_flatten_together() {
        let yaml = r#"
url: "git@github.com:user/repo.git"
config:
  user.email: "work@example.com"
  core:
    autocrlf: "true"
"#;
        let cfg: GitRepoConfig = serde_yml::from_str(yaml).unwrap();
        let config = cfg.config.unwrap();
        assert_eq!(
            config.entries.get("user.email").unwrap(),
            "work@example.com"
        );
        assert_eq!(config.entries.get("core.autocrlf").unwrap(), "true");
    }

    // ── HashMap of repos (as used by Overlay.git) ────────────────────────

    #[test]
    fn repo_map_yaml_mixes_simple_detailed_and_worktree_forms() {
        let yaml = r#"
".tmux/plugins/tpm": "https://github.com/tmux-plugins/tpm"
".config/nvim":
  url: "git@github.com:user/nvim-config.git"
  branch: main
  recurse_submodules: true
"projects/mylib":
  url: "git@github.com:user/mylib.git"
  worktree: true
  worktrees:
    feature-x: "feature/x"
  remotes:
    upstream:
      url: "git@github.com:upstream/mylib.git"
  config:
    user.email: "work@example.com"
"#;
        let repos: HashMap<String, GitRepoConfig> = serde_yml::from_str(yaml).unwrap();

        // Simple form
        let tpm = &repos[".tmux/plugins/tpm"];
        assert_eq!(tpm.url, "https://github.com/tmux-plugins/tpm");
        assert_eq!(tpm.branch, None);

        // Detailed form
        let nvim = &repos[".config/nvim"];
        assert_eq!(nvim.url, "git@github.com:user/nvim-config.git");
        assert_eq!(nvim.branch.as_deref(), Some("main"));
        assert!(nvim.recurse_submodules);

        // Worktree form
        let mylib = &repos["projects/mylib"];
        assert!(mylib.worktree);
        assert_eq!(
            mylib
                .worktrees
                .as_ref()
                .unwrap()
                .get("feature-x")
                .unwrap()
                .branch,
            "feature/x"
        );
        assert!(mylib.remotes.is_some());
        assert!(mylib.config.is_some());
    }

    #[test]
    fn repo_map_toml_mixes_simple_detailed_and_worktree_forms() {
        let toml_str = r#"
".tmux/plugins/tpm" = "https://github.com/tmux-plugins/tpm"

[".config/nvim"]
url = "git@github.com:user/nvim-config.git"
branch = "main"
recurse_submodules = true

["projects/mylib"]
url = "git@github.com:user/mylib.git"
worktree = true

["projects/mylib".worktrees]
feature-x = "feature/x"

["projects/mylib".remotes.upstream]
url = "git@github.com:upstream/mylib.git"

["projects/mylib".config]
"user.email" = "work@example.com"
"#;
        let repos: HashMap<String, GitRepoConfig> = toml::from_str(toml_str).unwrap();

        let tpm = &repos[".tmux/plugins/tpm"];
        assert_eq!(tpm.url, "https://github.com/tmux-plugins/tpm");

        let nvim = &repos[".config/nvim"];
        assert_eq!(nvim.url, "git@github.com:user/nvim-config.git");
        assert_eq!(nvim.branch.as_deref(), Some("main"));

        let mylib = &repos["projects/mylib"];
        assert!(mylib.worktree);
        assert_eq!(
            mylib
                .worktrees
                .as_ref()
                .unwrap()
                .get("feature-x")
                .unwrap()
                .branch,
            "feature/x"
        );
    }

    // ── AllGitForms (git field: string / single / map) ───────────────────

    /// Helper: deserialize a YAML value through `deserialize_git_field`.
    fn git_field_from_yaml(yaml: &str) -> Option<HashMap<String, GitRepoConfig>> {
        // Wrap the value under a `git` key so we can use an Overlay-like struct.
        #[derive(Deserialize)]
        struct Wrapper {
            #[serde(default, deserialize_with = "super::deserialize_git_field")]
            git: Option<HashMap<String, GitRepoConfig>>,
        }
        let doc = format!("git: {yaml}");
        let w: Wrapper = serde_yml::from_str(&doc).unwrap();
        w.git
    }

    #[test]
    fn git_field_bare_url_string_maps_to_root_path() {
        let repos = git_field_from_yaml(r#""https://github.com/user/repo.git""#).unwrap();
        assert_eq!(repos.len(), 1);
        let cfg = &repos["."];
        assert_eq!(cfg.url, "https://github.com/user/repo.git");
        assert_eq!(cfg.branch, None);
        assert!(!cfg.recurse_submodules);
    }

    #[test]
    fn git_field_single_detailed_repo_maps_to_root_path() {
        let repos = git_field_from_yaml(
            r#"
  url: "git@github.com:user/repo.git"
  branch: main
  recurse_submodules: true
"#,
        )
        .unwrap();
        assert_eq!(repos.len(), 1);
        let cfg = &repos["."];
        assert_eq!(cfg.url, "git@github.com:user/repo.git");
        assert_eq!(cfg.branch.as_deref(), Some("main"));
        assert!(cfg.recurse_submodules);
    }

    #[test]
    fn git_field_map_form_still_parses_multiple_paths() {
        let repos = git_field_from_yaml(
            r#"
  ".tmux/plugins/tpm": "https://github.com/tmux-plugins/tpm"
  ".config/nvim":
    url: "git@github.com:user/nvim-config.git"
    branch: main
"#,
        )
        .unwrap();
        assert_eq!(repos.len(), 2);
        assert_eq!(
            repos[".tmux/plugins/tpm"].url,
            "https://github.com/tmux-plugins/tpm"
        );
        assert_eq!(
            repos[".config/nvim"].url,
            "git@github.com:user/nvim-config.git"
        );
        assert_eq!(repos[".config/nvim"].branch.as_deref(), Some("main"));
    }

    #[test]
    fn git_field_absent_yields_none() {
        #[derive(Deserialize)]
        struct Wrapper {
            #[serde(default, deserialize_with = "super::deserialize_git_field")]
            git: Option<HashMap<String, GitRepoConfig>>,
        }
        let w: Wrapper = serde_yml::from_str("other: value").unwrap();
        assert!(w.git.is_none());
    }

    // ── per_worktree_config defaults ─────────────────────────────────────

    #[test]
    fn per_worktree_config_defaults_true_when_worktree_enabled() {
        let yaml = r#"
url: "git@github.com:user/repo.git"
worktree: true
"#;
        let cfg: GitRepoConfig = serde_yml::from_str(yaml).unwrap();
        assert!(cfg.worktree);
        assert!(cfg.per_worktree_config);
    }

    #[test]
    fn per_worktree_config_defaults_false_without_worktree() {
        let yaml = r#"
url: "git@github.com:user/repo.git"
"#;
        let cfg: GitRepoConfig = serde_yml::from_str(yaml).unwrap();
        assert!(!cfg.worktree);
        assert!(!cfg.per_worktree_config);
    }

    #[test]
    fn per_worktree_config_explicit_false_overrides_worktree_default() {
        let yaml = r#"
url: "git@github.com:user/repo.git"
worktree: true
per_worktree_config: false
"#;
        let cfg: GitRepoConfig = serde_yml::from_str(yaml).unwrap();
        assert!(cfg.worktree);
        assert!(!cfg.per_worktree_config);
    }

    #[test]
    fn per_worktree_config_explicit_true_enables_without_worktree() {
        let yaml = r#"
url: "git@github.com:user/repo.git"
per_worktree_config: true
"#;
        let cfg: GitRepoConfig = serde_yml::from_str(yaml).unwrap();
        assert!(!cfg.worktree);
        assert!(cfg.per_worktree_config);
    }

    // ── worktree_config ──────────────────────────────────────────────────

    #[test]
    fn worktree_config_yaml_parses_separately_from_config() {
        let yaml = r#"
url: "git@github.com:user/repo.git"
worktree: true
config:
  core.bare: "false"
  extensions.worktreeConfig: "true"
worktree_config:
  core.bare: "true"
"#;
        let cfg: GitRepoConfig = serde_yml::from_str(yaml).unwrap();
        let config = cfg.config.unwrap();
        assert_eq!(config.entries.get("core.bare").unwrap(), "false");
        assert_eq!(
            config.entries.get("extensions.worktreeConfig").unwrap(),
            "true"
        );
        let wt_config = cfg.worktree_config.unwrap();
        assert_eq!(wt_config.entries.get("core.bare").unwrap(), "true");
    }

    #[test]
    fn worktree_config_toml_parses_separately_from_config() {
        let toml_str = r#"
url = "git@github.com:user/repo.git"
worktree = true

[config]
"core.bare" = "false"
"extensions.worktreeConfig" = "true"

[worktree_config]
"core.bare" = "true"
"#;
        let cfg: GitRepoConfig = toml::from_str(toml_str).unwrap();
        let config = cfg.config.unwrap();
        assert_eq!(config.entries.get("core.bare").unwrap(), "false");
        let wt_config = cfg.worktree_config.unwrap();
        assert_eq!(wt_config.entries.get("core.bare").unwrap(), "true");
    }

    // ── WorktreeEntry ────────────────────────────────────────────────────

    #[test]
    fn worktree_entry_simple_string_sets_branch_without_config() {
        let yaml = r#""feature/x""#;
        let entry: WorktreeEntry = serde_yml::from_str(yaml).unwrap();
        assert_eq!(entry.branch, "feature/x");
        assert!(entry.config.is_none());
    }

    #[test]
    fn worktree_entry_detailed_form_parses_branch_and_config() {
        let yaml = r#"
branch: "develop"
config:
  user.email: "dev@example.com"
"#;
        let entry: WorktreeEntry = serde_yml::from_str(yaml).unwrap();
        assert_eq!(entry.branch, "develop");
        let config = entry.config.unwrap();
        assert_eq!(config.entries.get("user.email").unwrap(), "dev@example.com");
    }

    #[test]
    fn worktree_entry_detailed_form_without_config_leaves_config_none() {
        let yaml = r#"
branch: "develop"
"#;
        let entry: WorktreeEntry = serde_yml::from_str(yaml).unwrap();
        assert_eq!(entry.branch, "develop");
        assert!(entry.config.is_none());
    }

    #[test]
    fn worktree_entries_map_mixes_simple_and_detailed_forms() {
        let yaml = r#"
feature-x: "feature/x"
dev:
  branch: "develop"
  config:
    user.email: "dev@example.com"
hotfix:
  branch: "hotfix/123"
"#;
        let entries: HashMap<String, WorktreeEntry> = serde_yml::from_str(yaml).unwrap();
        assert_eq!(entries.len(), 3);

        let fx = &entries["feature-x"];
        assert_eq!(fx.branch, "feature/x");
        assert!(fx.config.is_none());

        let dev = &entries["dev"];
        assert_eq!(dev.branch, "develop");
        assert_eq!(
            dev.config
                .as_ref()
                .unwrap()
                .entries
                .get("user.email")
                .unwrap(),
            "dev@example.com"
        );

        let hotfix = &entries["hotfix"];
        assert_eq!(hotfix.branch, "hotfix/123");
        assert!(hotfix.config.is_none());
    }

    #[test]
    fn worktree_entries_map_mixes_simple_and_detailed_forms_toml() {
        let toml_str = r#"
[worktrees]
feature-x = "feature/x"

[worktrees.dev]
branch = "develop"

[worktrees.dev.config]
"user.email" = "dev@example.com"
"#;
        #[derive(Deserialize)]
        struct Wrapper {
            worktrees: HashMap<String, WorktreeEntry>,
        }
        let w: Wrapper = toml::from_str(toml_str).unwrap();

        let fx = &w.worktrees["feature-x"];
        assert_eq!(fx.branch, "feature/x");
        assert!(fx.config.is_none());

        let dev = &w.worktrees["dev"];
        assert_eq!(dev.branch, "develop");
        assert_eq!(
            dev.config
                .as_ref()
                .unwrap()
                .entries
                .get("user.email")
                .unwrap(),
            "dev@example.com"
        );
    }

    // ── Full repo config with worktree_config + WorktreeEntry ────────────

    #[test]
    fn full_repo_config_combines_worktrees_config_and_worktree_config() {
        let yaml = r#"
url: "git@github.com:user/repo.git"
worktree: true
config:
  user.email: "work@example.com"
worktree_config:
  core.bare: "true"
worktrees:
  feature-x: "feature/x"
  dev:
    branch: "develop"
    config:
      user.email: "dev@example.com"
"#;
        let cfg: GitRepoConfig = serde_yml::from_str(yaml).unwrap();
        assert!(cfg.worktree);
        assert!(cfg.per_worktree_config);

        // Shared config
        let config = cfg.config.unwrap();
        assert_eq!(
            config.entries.get("user.email").unwrap(),
            "work@example.com"
        );

        // Bare repo worktree config
        let wt_config = cfg.worktree_config.unwrap();
        assert_eq!(wt_config.entries.get("core.bare").unwrap(), "true");

        // Worktrees
        let wts = cfg.worktrees.unwrap();
        assert_eq!(wts["feature-x"].branch, "feature/x");
        assert!(wts["feature-x"].config.is_none());
        assert_eq!(wts["dev"].branch, "develop");
        assert_eq!(
            wts["dev"]
                .config
                .as_ref()
                .unwrap()
                .entries
                .get("user.email")
                .unwrap(),
            "dev@example.com"
        );
    }
}
