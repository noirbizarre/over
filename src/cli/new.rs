use std::collections::HashMap;
use std::fs;
use std::path::{Component, Path, PathBuf};

use anyhow::{Context as _, Result, anyhow, bail};
use choisir::{DefaultDisplay, PromptLayout, SearchMode};
use clap::Args;
use config::{Config, File, FileFormat};

use crate::exec::Context;
use crate::overlays::{BASENAME, DEFAULT_TARGET, Format, Repository};
use crate::ui;
use crate::ui::prompt::Prompts;
use crate::ui::style;

use super::CLI;

#[derive(Args, Debug)]
pub struct Params {
    #[arg(help = "Overlay path within the repository (e.g. apps/myapp)")]
    path: Option<String>,

    #[arg(help = "Target directory for the overlay")]
    target: Option<String>,

    #[command(flatten)]
    root: super::common::TargetRoot,

    #[arg(long, short, value_enum, help = "Overlay descriptor format")]
    format: Option<Format>,

    #[arg(long, short = 'n', help = "Run without applying changes")]
    dry_run: bool,

    #[arg(
        long,
        help = "Overwrite an existing descriptor, without offering to absorb files"
    )]
    force: bool,
}

pub async fn execute(cli: &CLI, args: &Params) -> Result<()> {
    let home = cli.resolve_home()?;
    let repo = Repository::new(home.clone());
    let prompts = Prompts::default();
    let can_prompt = crate::actions::git::layout::terminal_available(false);

    // Resolve format: --format flag > root config preference > default (toml)
    let format = args
        .format
        .or_else(|| repo.preferred_format())
        .unwrap_or_default();

    // Resolve overlay path (prompt if not provided)
    let path = match &args.path {
        Some(p) => p.clone(),
        None if !can_prompt => bail!("an overlay path is required: over new PATH [TARGET]"),
        None => prompts
            .input()
            .with_prompt("Overlay path")
            .interact_text()
            .map_err(|e| anyhow!("prompt cancelled: {}", e))?,
    };
    let overlay_root = validate_overlay_path(&home, &path, format)?;

    // Resolve target (prompt with default if not provided)
    let target_str = match &args.target {
        Some(t) => t.clone(),
        None if !can_prompt => DEFAULT_TARGET.to_string(),
        None => prompts
            .input()
            .with_prompt("Target directory")
            .default(DEFAULT_TARGET.to_string())
            .layout(PromptLayout {
                // Defaults are display hints, not abbreviated values or editable prefill.
                input_default_display: DefaultDisplay::Hint,
                ..Default::default()
            })
            .interact_text()
            .map_err(|e| anyhow!("prompt cancelled: {}", e))?,
    };

    // Check the overlay does not already exist
    let descriptor = overlay_root.join(format!("{}.{}", BASENAME, format.extension()));
    if let Some(existing) = Repository::descriptor_in(&overlay_root, "overlay")? {
        // A second descriptor makes the overlay unreadable, and replacing one written in
        // another format would mean deleting a file the user wrote.
        if existing != descriptor {
            bail!(
                "overlay already has a descriptor at {}; select its format with --format, or remove it first",
                style::path(existing.display()).for_stderr()
            );
        }
        if !args.force {
            bail!(
                "overlay already exists at {}",
                style::path(overlay_root.display()).for_stderr()
            );
        }
    }

    let ctx = Context::builder()
        .dry_run(args.dry_run)
        .debug(cli.debug)
        .verbose(cli.verbose)
        .force(args.force)
        .root(args.root.resolve()?)
        .repository(repo.clone())
        .build();
    let (descriptor_target, resolved_target) = planned_target(&ctx, &overlay_root, &target_str)?;

    if cli.debug {
        tracing::debug!(
            overlay_root = %style::repository(overlay_root.display()).for_stderr(),
            descriptor = %style::path(descriptor.display()).for_stderr(),
            target = %style::path(&target_str).for_stderr(),
            resolved = %style::path(resolved_target.display()).for_stderr(),
            format = %format,
            "creating new overlay",
        );
    }

    // Collect git entries and files to absorb before writing anything
    let mut git_entries: HashMap<String, String> = HashMap::new();
    let mut files_to_absorb: Vec<PathBuf> = Vec::new();

    // Absorbing moves files, so it only ever follows an explicit choice.
    if resolved_target.is_dir() && !args.force && can_prompt {
        discover_and_prompt_absorb(
            &resolved_target,
            &prompts,
            &mut git_entries,
            &mut files_to_absorb,
        )?;
    }

    drop(prompts);
    // Validate serialization before publishing any descriptor or absorbing files.
    let content = build_descriptor(descriptor_target.as_deref(), format, &git_entries)?;
    Config::builder()
        .add_source(File::from_str(
            &content,
            match format {
                Format::Toml => FileFormat::Toml,
                Format::Yaml => FileFormat::Yaml,
            },
        ))
        .build()?;

    // Create the overlay directory
    if !args.dry_run {
        fs::create_dir_all(&overlay_root).with_context(|| {
            format!(
                "cannot create directory {}",
                std::path::Path::new(&overlay_root).display()
            )
        })?;
    }
    ui::info(format!(
        "{} {} {}",
        style::heading(if args.dry_run {
            "Would create overlay directory"
        } else {
            "Created overlay directory"
        }),
        style::path(&path),
        style::white_b(&format!("({})", format)),
    ));

    if args.dry_run {
        ui::info(format!(
            "{}",
            style::heading("Descriptor content (dry-run):")
        ));
        ui::literal(&content)?;
    } else {
        // Published like any edit to a declaration, so an interrupted `--force` keeps the old one.
        let existing = crate::utils::found(fs::read(&descriptor))
            .with_context(|| format!("cannot read {}", descriptor.display()))?;
        crate::document_edit::publish(&descriptor, existing.as_deref(), content.as_bytes())?;
    }

    // Absorb selected files/directories
    if !files_to_absorb.is_empty() {
        // Preview and real ingestion must see identical prospective routing and origins.
        let overlay = prospective_overlay(
            &repo,
            &overlay_root,
            descriptor_target.as_deref(),
            &git_entries,
        )?;
        let ctx = ctx.with_overlay(overlay.clone()).resolve_data()?;
        overlay.add_files(&ctx, &files_to_absorb).await?;
    }

    ui::info(format!(
        "{} {} {} {}{}",
        style::heading("Overlay"),
        style::overlay(repo.canonical_name(&path)?),
        style::white_b(if args.dry_run {
            "would be created targeting"
        } else {
            "created targeting"
        }),
        style::path(resolved_target.display()),
        if files_to_absorb.is_empty() {
            String::new()
        } else {
            format!(
                " ({} {})",
                files_to_absorb.len(),
                if args.dry_run {
                    "to absorb"
                } else if files_to_absorb.len() == 1 {
                    "path absorbed"
                } else {
                    "paths absorbed"
                },
            )
        },
    ));

    Ok(())
}

fn planned_target(ctx: &Context, root: &Path, target: &str) -> Result<(Option<String>, PathBuf)> {
    let inherited = prospective_overlay(&ctx.repository, root, None, &HashMap::new())?;
    let planned = prospective_overlay(&ctx.repository, root, Some(target), &HashMap::new())?;
    let resolved =
        planned.resolve_target(ctx.with_overlay(planned.clone()).resolve_data()?.as_ref())?;
    // Equal relative strings are not equal assignments when declared in different directories.
    let omitted = target == inherited.target
        && resolved
            == inherited
                .resolve_target(ctx.with_overlay(inherited.clone()).resolve_data()?.as_ref())?;
    Ok(((!omitted).then(|| target.to_owned()), resolved))
}

fn validate_overlay_path(home: &Path, path: &str, format: Format) -> Result<PathBuf> {
    use crate::overlays::mapping::{absolute, physical};

    anyhow::ensure!(
        !path.is_empty() && !path.contains(['\\', '\0'])
            && Path::new(path).components().all(|part| {
                matches!(part, Component::Normal(name) if !name.eq_ignore_ascii_case(".git") && !name.eq_ignore_ascii_case(".over"))
            }),
        "overlay path must be a repository-relative path without traversal or administration directories"
    );
    let home = absolute(home)?;
    let root = home.join(path);
    let boundary = physical(&home)?;
    let descriptor = root.join(format!("{BASENAME}.{}", format.extension()));
    // Check the descriptor leaf too: --force must not follow an external file alias.
    anyhow::ensure!(
        root != home
            && physical(&root)?.starts_with(&boundary)
            && physical(&descriptor)?.starts_with(&boundary),
        "overlay path escapes the repository"
    );
    Ok(root)
}

/// Retain inherited policy and origins without requiring the preview directory to exist.
fn prospective_overlay(
    repo: &Repository,
    root: &Path,
    target: Option<&str>,
    git_entries: &HashMap<String, String>,
) -> Result<crate::overlays::Overlay> {
    let mut overlay = crate::overlays::Overlay::new(repo, root)?;
    if let Some(target) = target {
        overlay.target = target.to_owned();
        overlay.target_origin = root.to_path_buf();
    }
    // Parse the same planned declarations so preview staging sees the new Git units too.
    if !git_entries.is_empty() {
        let planned = Config::builder()
            .add_source(File::from_str(
                &build_toml_descriptor(None, git_entries),
                FileFormat::Toml,
            ))
            .build()?;
        overlay.git.get_or_insert_default().extend(
            planned.get::<HashMap<String, crate::actions::git::config::GitRepoConfig>>("git")?,
        );
    }
    Ok(overlay)
}

/// Walk the target directory, categorise entries, and prompt the user to
/// select which files/directories/repos to absorb into the new overlay.
fn discover_and_prompt_absorb(
    target: &Path,
    prompts: &Prompts,
    git_entries: &mut HashMap<String, String>,
    files_to_absorb: &mut Vec<PathBuf>,
) -> Result<()> {
    let entries = fs::read_dir(target)?;

    let mut items: Vec<(String, PathBuf, bool)> = Vec::new(); // (label, path, is_git_repo)

    for entry in entries {
        let entry = entry?;
        let path = entry.path();
        let name = entry.file_name().to_str().unwrap_or_default().to_string();
        let is_git = path.is_dir() && path.join(".git").exists();
        let label = if is_git {
            format!("{name}/ (git repo)")
        } else if path.is_dir() {
            format!("{name}/")
        } else {
            name.clone()
        };
        items.push((label, path, is_git));
    }

    if items.is_empty() {
        return Ok(());
    }

    items.sort_by(|a, b| a.0.cmp(&b.0));

    let selections = prompts
        .multi_select()
        .search(SearchMode::Typeahead)
        .with_prompt("Target exists — select entries to absorb")
        .items(
            items
                .into_iter()
                .map(|(label, path, is_git)| ((path, is_git), label)),
        )
        .interact()
        .map_err(|e| anyhow!("prompt cancelled: {}", e))?;

    for (path, is_git) in selections {
        if is_git {
            // Extract remote origin URL via git2
            if let Some((name, url)) = extract_git_remote(&path) {
                git_entries.insert(name, url);
            } else {
                ui::warn(format!(
                    "not declaring repository {}: it has no `origin` remote URL to clone from",
                    style::path(path.display()).for_stderr()
                ));
            }
        } else {
            files_to_absorb.push(path);
        }
    }

    Ok(())
}

/// Open a git repository and extract the origin remote URL.
/// Returns `(directory_name, url)`.
fn extract_git_remote(path: &Path) -> Option<(String, String)> {
    let repo = git2::Repository::open(path).ok()?;
    let remote = repo.find_remote("origin").ok()?;
    let url = remote.url().ok()?.to_string();
    let name = path.file_name()?.to_str()?.to_string();
    Some((name, url))
}

/// Build the overlay descriptor file content in the given format.
fn build_descriptor(
    target: Option<&str>,
    format: Format,
    git_entries: &HashMap<String, String>,
) -> Result<String> {
    let body = match format {
        Format::Toml => build_toml_descriptor(target, git_entries),
        Format::Yaml => build_yaml_descriptor(target, git_entries)?,
    };
    Ok(format.schema_header(crate::overlays::OVERLAY_SCHEMA_URL) + &body)
}

fn build_toml_descriptor(target: Option<&str>, git_entries: &HashMap<String, String>) -> String {
    let mut out = String::new();

    if let Some(target) = target {
        out.push_str(&format!(
            "target = {}\n",
            toml::Value::String(target.into())
        ));
    }

    if !git_entries.is_empty() {
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str("[git]\n");
        let mut entries: Vec<_> = git_entries.iter().collect();
        entries.sort_by_key(|(k, _)| *k);
        for (name, url) in entries {
            out.push_str(&format!(
                "{} = {{ url = {} }}\n",
                // TOML keys require single-line quoting; the value serializer
                // may choose multiline strings, whereas JSON always escapes them.
                serde_json::Value::String(name.clone()),
                toml::Value::String(url.clone())
            ));
        }
    }

    out
}

fn build_yaml_descriptor(
    target: Option<&str>,
    git_entries: &HashMap<String, String>,
) -> Result<String> {
    let mut out = String::new();

    if let Some(target) = target {
        // JSON strings are YAML-compatible quoted scalars, including control
        // characters; hand quoting would change Windows paths and templates.
        out.push_str(&format!("target: {}\n", serde_json::to_string(target)?));
    }

    if !git_entries.is_empty() {
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str("git:\n");
        let mut entries: Vec<_> = git_entries.iter().collect();
        entries.sort_by_key(|(k, _)| *k);
        for (name, url) in entries {
            out.push_str(&format!(
                "  {}:\n    url: {}\n",
                serde_json::to_string(name)?,
                serde_json::to_string(url)?
            ));
        }
    }

    Ok(out)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use tempfile::TempDir;

    use super::*;

    #[rstest::rstest]
    #[case("dest", "dest", true)]
    #[case("~", "~", false)]
    #[case("~/dest", "~/dest", false)]
    #[case("dest", "other", true)]
    fn prospective_targets_preserve_declaration_origins(
        #[case] inherited: &str,
        #[case] target: &str,
        #[case] explicit: bool,
    ) {
        let temp = TempDir::new().unwrap();
        fs::write(
            temp.path().join("over.toml"),
            format!("target = '{inherited}'"),
        )
        .unwrap();
        let root = temp.path().join("apps/demo");
        let repo = Repository::new(temp.path().to_path_buf());
        let ctx = Context::builder()
            .repository(repo.clone())
            .root(temp.path().join("home"))
            .build();
        let (assignment, resolved) = planned_target(&ctx, &root, target).unwrap();
        assert_eq!(assignment.is_some(), explicit);
        let expected = if target == "~" {
            temp.path().join("home")
        } else if let Some(tail) = target.strip_prefix("~/") {
            temp.path().join("home").join(tail)
        } else {
            root.join(target)
        };
        assert_eq!(resolved, expected);
        fs::create_dir_all(&root).unwrap();
        fs::write(
            root.join("over.toml"),
            build_descriptor(assignment.as_deref(), Format::Toml, &HashMap::new()).unwrap(),
        )
        .unwrap();
        let actual = repo.get("apps/demo").unwrap();
        assert_eq!(
            actual
                .resolve_target(&ctx.with_overlay(actual.clone()).resolve_data().unwrap())
                .unwrap(),
            resolved
        );
    }

    #[test]
    fn invalid_inherited_configuration_fails_before_new_overlay_creation() {
        let temp = TempDir::new().unwrap();
        fs::write(temp.path().join("over.toml"), "target = [invalid").unwrap();
        let root = temp.path().join("demo");
        let ctx = Context::builder()
            .repository(Repository::new(temp.path().to_path_buf()))
            .build();
        assert!(planned_target(&ctx, &root, "dest").is_err());
        assert!(!root.exists());
    }

    #[rstest::rstest]
    #[case("")]
    #[case(".")]
    #[case("../escape")]
    #[case("apps/../../escape")]
    #[case("/absolute")]
    #[case(".git/objects")]
    #[case(".over/secrets")]
    fn new_overlay_paths_reject_escapes_before_creating_directories(#[case] path: &str) {
        let temp = TempDir::new().unwrap();
        assert!(validate_overlay_path(temp.path(), path, Format::Toml).is_err());
        assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 0);
        assert_eq!(
            validate_overlay_path(temp.path(), "apps/demo", Format::Toml).unwrap(),
            temp.path().join("apps/demo")
        );
    }

    #[cfg(unix)]
    #[test]
    fn new_overlay_paths_reject_external_directory_and_descriptor_aliases() {
        use std::os::unix::fs::symlink;

        let temp = TempDir::new().unwrap();
        let external = TempDir::new().unwrap();
        symlink(external.path(), temp.path().join("alias")).unwrap();
        assert!(validate_overlay_path(temp.path(), "alias/demo", Format::Toml).is_err());
        fs::create_dir(temp.path().join("demo")).unwrap();
        fs::write(external.path().join("over.toml"), "original").unwrap();
        symlink(
            external.path().join("over.toml"),
            temp.path().join("demo/over.toml"),
        )
        .unwrap();
        assert!(validate_overlay_path(temp.path(), "demo", Format::Toml).is_err());
        assert_eq!(
            fs::read_to_string(external.path().join("over.toml")).unwrap(),
            "original"
        );
        let alias_root = temp.path().join("repository-alias");
        symlink(external.path(), &alias_root).unwrap();
        assert!(validate_overlay_path(&alias_root, "valid/nested", Format::Toml).is_ok());
    }

    #[tokio::test]
    async fn preview_absorbs_selected_files_with_inherited_mappings_without_writing() {
        let temp = TempDir::new().unwrap();
        let home = temp.path().join("repo");
        let target = temp.path().join("target");
        let mapped = temp.path().join("mapped");
        fs::create_dir(&home).unwrap();
        fs::create_dir(&target).unwrap();
        fs::create_dir(&mapped).unwrap();
        fs::write(
            home.join("over.toml"),
            format!(
                "target = '{}'\n[[rules]]\npath = 'ov/config'\ntarget = '{}'\n",
                target.display(),
                mapped.display()
            ),
        )
        .unwrap();
        let file = mapped.join("settings");
        fs::write(&file, "original").unwrap();
        let regular = target.join("plain");
        fs::write(&regular, "regular").unwrap();
        let repo = Repository::new(home.clone());
        let overlay =
            prospective_overlay(&repo, &home.join("ov"), Some("~/target"), &HashMap::new())
                .unwrap();
        assert_eq!(overlay.target, "~/target");
        let ctx = Context::builder()
            .repository(repo)
            .root(temp.path().to_path_buf())
            .overlay(overlay.clone())
            .dry_run(true)
            .build();
        overlay
            .add_files(
                &ctx.resolve_data().unwrap(),
                &[file.clone(), regular.clone()],
            )
            .await
            .unwrap();
        assert_eq!(fs::read_to_string(file).unwrap(), "original");
        assert_eq!(fs::read_to_string(regular).unwrap(), "regular");
        assert!(!home.join("ov").exists());
        assert_eq!(fs::read_dir(&home).unwrap().count(), 1);
    }

    #[rstest::rstest]
    #[case(Format::Toml)]
    #[case(Format::Yaml)]
    fn descriptors_round_trip_quoted_paths_templates_and_literal_repository_names(
        #[case] format: Format,
    ) {
        let target = "C:\\a\"b\\{{ env(\"HOME\") }}\nnext";
        let url = "ssh://example/a\\b\"c\nnext";
        let git = ["client.api", "true", "a: b", "a\"b\\c", "a\nb"]
            .into_iter()
            .map(|name| (name.to_owned(), url.to_owned()))
            .collect();
        let content = build_descriptor(Some(target), format, &git).unwrap();
        let parsed: serde_json::Value = Config::builder()
            .add_source(File::from_str(
                &content,
                match format {
                    Format::Toml => FileFormat::Toml,
                    Format::Yaml => FileFormat::Yaml,
                },
            ))
            .build()
            .unwrap()
            .try_deserialize()
            .unwrap();
        assert_eq!(parsed["target"], target);
        for name in git.keys() {
            assert_eq!(parsed["git"][name]["url"], url);
        }
        assert_eq!(parsed["git"].as_object().unwrap().len(), git.len());
    }

    // ── build_toml_descriptor ───────────────────────────────────────────

    #[test]
    fn toml_descriptor_without_target_or_git_is_empty() {
        let content = build_toml_descriptor(None, &HashMap::new());
        assert_eq!(content, "");
    }

    #[test]
    fn toml_descriptor_with_target_writes_target_line() {
        let content = build_toml_descriptor(Some("~/apps/myapp"), &HashMap::new());
        assert_eq!(content, "target = \"~/apps/myapp\"\n");
    }

    #[test]
    fn toml_descriptor_with_git_writes_target_and_git_section() {
        let mut git = HashMap::new();
        git.insert(
            "myrepo".to_string(),
            "https://github.com/user/myrepo.git".to_string(),
        );
        let content = build_toml_descriptor(Some("~/apps/myapp"), &git);
        assert_eq!(
            content,
            "target = \"~/apps/myapp\"\n\n[git]\n\"myrepo\" = { url = \"https://github.com/user/myrepo.git\" }\n"
        );
    }

    #[test]
    fn toml_descriptor_without_target_omits_target_key_but_keeps_sorted_git() {
        let mut git = HashMap::new();
        git.insert("zrepo".to_string(), "https://example.com/z.git".to_string());
        git.insert("arepo".to_string(), "https://example.com/a.git".to_string());
        let content = build_toml_descriptor(None, &git);
        assert!(
            !content.contains("target"),
            "should not contain target when None"
        );
        let a_pos = content.find("arepo").unwrap();
        let z_pos = content.find("zrepo").unwrap();
        assert!(a_pos < z_pos, "entries should be sorted alphabetically");
    }

    #[test]
    fn toml_descriptor_git_entries_are_sorted_alphabetically() {
        let mut git = HashMap::new();
        git.insert("zrepo".to_string(), "https://example.com/z.git".to_string());
        git.insert("arepo".to_string(), "https://example.com/a.git".to_string());
        let content = build_toml_descriptor(Some("~"), &git);
        let a_pos = content.find("arepo").unwrap();
        let z_pos = content.find("zrepo").unwrap();
        assert!(a_pos < z_pos, "entries should be sorted alphabetically");
    }

    #[test]
    fn toml_descriptor_accepts_absolute_target_path() {
        let content = build_toml_descriptor(Some("/opt/myapp"), &HashMap::new());
        assert_eq!(content, "target = \"/opt/myapp\"\n");
    }

    #[test]
    fn toml_descriptor_lists_every_git_entry_provided() {
        let mut git = HashMap::new();
        git.insert("alpha".to_string(), "https://example.com/a.git".to_string());
        git.insert("beta".to_string(), "https://example.com/b.git".to_string());
        git.insert("gamma".to_string(), "https://example.com/g.git".to_string());
        let content = build_toml_descriptor(None, &git);
        assert!(content.contains("[git]"));
        assert!(content.contains("\"alpha\" = { url ="));
        assert!(content.contains("\"beta\" = { url ="));
        assert!(content.contains("\"gamma\" = { url ="));
    }

    // ── build_yaml_descriptor ───────────────────────────────────────────

    #[test]
    fn yaml_descriptor_without_target_or_git_is_empty() {
        let content = build_yaml_descriptor(None, &HashMap::new()).unwrap();
        assert_eq!(content, "");
    }

    #[test]
    fn yaml_descriptor_with_target_writes_target_line() {
        let content = build_yaml_descriptor(Some("~/apps/myapp"), &HashMap::new()).unwrap();
        assert_eq!(content, "target: \"~/apps/myapp\"\n");
    }

    #[test]
    fn yaml_descriptor_with_git_writes_target_and_git_section() {
        let mut git = HashMap::new();
        git.insert(
            "myrepo".to_string(),
            "https://github.com/user/myrepo.git".to_string(),
        );
        let content = build_yaml_descriptor(Some("~/apps/myapp"), &git).unwrap();
        assert_eq!(
            content,
            "target: \"~/apps/myapp\"\n\ngit:\n  \"myrepo\":\n    url: \"https://github.com/user/myrepo.git\"\n"
        );
    }

    #[test]
    fn yaml_descriptor_git_entries_are_sorted_alphabetically() {
        let mut git = HashMap::new();
        git.insert("zrepo".to_string(), "https://example.com/z.git".to_string());
        git.insert("arepo".to_string(), "https://example.com/a.git".to_string());
        let content = build_yaml_descriptor(None, &git).unwrap();
        let a_pos = content.find("arepo").unwrap();
        let z_pos = content.find("zrepo").unwrap();
        assert!(a_pos < z_pos, "entries should be sorted alphabetically");
    }

    // ── build_descriptor (dispatch) ─────────────────────────────────────

    #[test]
    fn build_descriptor_toml_format_delegates_to_toml_builder() {
        let content = build_descriptor(Some("~/test"), Format::Toml, &HashMap::new()).unwrap();
        assert_eq!(
            content,
            "#:schema https://noirbizarre.github.io/over/schemas/overlay.json\ntarget = \"~/test\"\n"
        );
    }

    #[test]
    fn build_descriptor_yaml_format_delegates_to_yaml_builder() {
        let content = build_descriptor(Some("~/test"), Format::Yaml, &HashMap::new()).unwrap();
        assert_eq!(
            content,
            "# $schema: https://noirbizarre.github.io/over/schemas/overlay.json\ntarget: \"~/test\"\n"
        );
    }

    #[test]
    fn a_toml_descriptor_without_settings_contains_only_the_schema_directive() {
        let content = build_descriptor(None, Format::Toml, &HashMap::new()).unwrap();
        assert_eq!(
            content,
            "#:schema https://noirbizarre.github.io/over/schemas/overlay.json\n"
        );
    }

    #[test]
    fn a_yaml_descriptor_without_settings_contains_only_the_schema_modeline() {
        let content = build_descriptor(None, Format::Yaml, &HashMap::new()).unwrap();
        assert_eq!(
            content,
            "# $schema: https://noirbizarre.github.io/over/schemas/overlay.json\n"
        );
    }

    #[test]
    fn build_descriptor_toml_with_git_includes_git_section() {
        let mut git = HashMap::new();
        git.insert("repo".to_string(), "https://example.com/r.git".to_string());
        let content = build_descriptor(Some("~/test"), Format::Toml, &git).unwrap();
        assert!(content.contains("[git]"));
        assert!(content.contains("\"repo\" = { url ="));
    }

    #[test]
    fn build_descriptor_yaml_with_git_includes_git_section() {
        let mut git = HashMap::new();
        git.insert("repo".to_string(), "https://example.com/r.git".to_string());
        let content = build_descriptor(Some("~/test"), Format::Yaml, &git).unwrap();
        assert!(content.contains("git:"));
        assert!(content.contains("  \"repo\":"));
        assert!(content.contains("    url:"));
    }

    // ── extract_git_remote ──────────────────────────────────────────────

    #[test]
    fn extract_git_remote_reads_origin_name_and_url() {
        let tmp = TempDir::new().unwrap();
        let repo_path = tmp.path().join("myrepo");
        fs::create_dir_all(&repo_path).unwrap();
        let repo = git2::Repository::init(&repo_path).unwrap();
        repo.remote("origin", "https://github.com/user/myrepo.git")
            .unwrap();

        let result = extract_git_remote(&repo_path);
        assert!(result.is_some());
        let (name, url) = result.unwrap();
        assert_eq!(name, "myrepo");
        assert_eq!(url, "https://github.com/user/myrepo.git");
    }

    #[test]
    fn extract_git_remote_without_origin_remote_returns_none() {
        let tmp = TempDir::new().unwrap();
        let repo_path = tmp.path().join("norepo");
        fs::create_dir_all(&repo_path).unwrap();
        git2::Repository::init(&repo_path).unwrap();
        // No origin remote added

        let result = extract_git_remote(&repo_path);
        assert!(result.is_none());
    }

    #[test]
    fn extract_git_remote_on_non_git_directory_returns_none() {
        let tmp = TempDir::new().unwrap();
        let dir = tmp.path().join("plaindir");
        fs::create_dir_all(&dir).unwrap();

        let result = extract_git_remote(&dir);
        assert!(result.is_none());
    }

    #[test]
    fn extract_git_remote_on_nonexistent_path_returns_none() {
        let result = extract_git_remote(Path::new("/nonexistent/path/xyz"));
        assert!(result.is_none());
    }

    // ── format resolution logic ─────────────────────────────────────────

    #[test]
    fn format_resolution_prefers_explicit_flag_over_config() {
        let flag = Some(Format::Yaml);
        let config = Some(Format::Toml);
        let result = flag.or(config).unwrap_or_default();
        assert_eq!(result, Format::Yaml);
    }

    #[test]
    fn format_resolution_falls_back_to_config_when_flag_absent() {
        let flag: Option<Format> = None;
        let config = Some(Format::Yaml);
        let result = flag.or(config).unwrap_or_default();
        assert_eq!(result, Format::Yaml);
    }

    #[test]
    fn format_resolution_defaults_to_toml_without_flag_or_config() {
        let flag: Option<Format> = None;
        let config: Option<Format> = None;
        let result = flag.or(config).unwrap_or_default();
        assert_eq!(result, Format::Toml);
    }
}
