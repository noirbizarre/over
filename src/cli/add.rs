use std::io::IsTerminal as _;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, anyhow};
use choisir::{DefaultDisplay, PromptLayout, SearchMode};
use clap::Args;

use crate::cli::CLI;
use crate::cli::common::resolve_inputs_with_missing;
use crate::exec::Context;
use crate::overlays::Repository;
use crate::ui;
use crate::ui::emojis;
use crate::ui::prompt::Prompts;
use crate::ui::style;

#[derive(Args, Debug)]
pub struct Params {
    #[arg(
        long,
        conflicts_with = "patch",
        help = "Declare crypt policy and stage encrypted content"
    )]
    crypt: bool,
    #[arg(
        value_name = "PATH",
        required_unless_present = "patch",
        help = "Files, directories, or glob patterns to add (optional with --patch)"
    )]
    files: Vec<String>,

    #[arg(
        short,
        long,
        help = "Select the target overlay (otherwise infer from file context or choose interactively)"
    )]
    overlay: Option<String>,

    #[command(flatten)]
    target: crate::cli::common::TargetRoot,

    #[arg(long, short = 'n', help = "Run without applying changes")]
    dry_run: bool,

    #[arg(
        long,
        short,
        help = "Replace different overlay content, and keep a symlink's destination without asking"
    )]
    force: bool,

    #[arg(
        short = 'p',
        long,
        help = "Interactively stage virtual-checkout changes by hunk"
    )]
    patch: bool,

    #[arg(
        long,
        help = "Use sudo to read protected targets, to infer the overlay and for --dry-run"
    )]
    sudo: bool,
}

pub async fn execute(cli: &CLI, args: &Params) -> Result<()> {
    tracing::debug!(?cli, ?args, "add command");

    let home = cli.resolve_home()?;
    let repo = Repository::new(home.clone());
    tracing::debug!(root = %style::repository(repo.root.display()).for_stderr(), "repository");

    let ctx = Context::builder()
        .dry_run(args.dry_run)
        .privileged_inspection(args.sudo && args.dry_run)
        .debug(cli.debug)
        .verbose(cli.verbose)
        .force(args.force)
        .root(args.target.resolve()?)
        .repository(repo)
        .build();

    let resolved = resolve_inputs_with_missing(&args.files, true)?;
    let mut selection_ctx = ctx.clone();
    // Set on the selection copy only: `--sudo` concerns inference, not the later work.
    std::sync::Arc::make_mut(&mut selection_ctx).privileged_inspection = args.sudo;
    let paths = resolved.clone();
    let explicit = args.overlay.clone();
    let (overlay, chosen) = tokio::task::spawn_blocking(move || {
        super::selection::select_with_choice(&selection_ctx, explicit.as_deref(), &paths)
    })
    .await??;
    tracing::debug!(?overlay, chosen, "resolved overlay");
    let mut ctx = ctx;
    let root = super::common::overlay_root(args.target.root.as_deref(), &overlay, &ctx.root)?;
    std::sync::Arc::make_mut(&mut ctx).root = root;
    // Naming or picking an overlay also lets added directories acquire their unowned files.
    std::sync::Arc::make_mut(&mut ctx).acquire_checkout_paths = chosen;
    let ctx = ctx.with_overlay(overlay.clone()).resolve_data()?;
    let routing = overlay.resolve_mappings(&ctx)?;
    for path in &resolved {
        routing.logical_path_for(path)?;
    }

    if args.crypt {
        let ctx = ctx.clone();
        let overlay = overlay.clone();
        let resolved = resolved.clone();
        let routing = routing.clone();
        let dry_run = args.dry_run;
        return tokio::task::spawn_blocking(move || -> Result<()> {
            let _ownership = if dry_run {
                None
            } else {
                Some(crate::materialize::virtual_checkout::state::mutation_guard()?)
            };
            let mut preview = (*ctx).clone();
            preview.dry_run = true;
            // Validate ownership and source drift before policy can replace selected index entries.
            let ordinary =
                crate::stage::preflight_crypt(&std::sync::Arc::new(preview), &overlay, &resolved)?;
            let (git, managed) =
                crate::materialize::virtual_checkout::git::discover_source(
                    &overlay.root,
                    overlay.branch.as_deref(),
                )?;
            let mut inputs = std::collections::BTreeMap::new();
            let mut moves = std::collections::BTreeMap::new();
            for physical in &resolved {
                anyhow::ensure!(
                    physical.is_file() && !physical.is_symlink(),
                    "--crypt requires individual regular files"
                );
                let logical = routing.logical_path_for(physical)?;
                // discover_source accounts for physical aliases such as macOS /var -> /private/var.
                let path = managed.join(&logical);
                if ordinary.contains(physical) {
                    moves.insert(
                        crate::crypt::access::root(&git)?.join(&path),
                        physical.clone(),
                    );
                }
                inputs.insert(path, physical.clone());
            }
            // Encryption policy and ciphertext belong to the source repository's own index.
            anyhow::ensure!(
                git.follows_head(),
                "over add --crypt writes to the source files; check out '{}' in the source repository first",
                git.tracked().unwrap_or("HEAD")
            );
            let tracked = git.tracked().map(str::to_owned);
            let git = git2::Repository::open(git.path())?;
            let mut ingestion = crate::crypt::ingest::Ingestion::prepare(&moves)?;
            if !dry_run {
                crate::stage::reserve_inputs(&ctx, &overlay, &resolved)?;
                let patterns = inputs
                    .keys()
                    .map(|path| path.to_string_lossy().replace('\\', "/"))
                    .collect::<Vec<_>>();
                crate::crypt::policy::update_inputs_with_ingestion(
                    &git,
                    &patterns,
                    &inputs,
                    &mut ingestion,
                )?;
                // An earlier plaintext snapshot must not hide the encrypted one.
                crate::materialize::virtual_checkout::staging::forget(
                    &crate::materialize::virtual_checkout::source::Source::tracking(
                        git2::Repository::open(git.path())?,
                        tracked,
                    ),
                    &inputs.keys().cloned().collect::<Vec<_>>(),
                )?;
            } else {
                for physical in inputs.values() {
                    ui::info(format!(
                        "Would encrypt and stage {}",
                        style::path(physical.display())
                    ));
                }
            }
            Ok(())
        })
        .await?;
    }

    if args.patch {
        // Patch selection must never fall through to move-and-link ingestion.
        let overlay = overlay.clone();
        return tokio::task::spawn_blocking(move || {
            crate::stage::patch::run(&ctx, &overlay, &resolved, crate::ui::patch::select)
        })
        .await?;
    }

    add_from_terminal(&ctx, &overlay, resolved, args.dry_run).await?;
    Ok(())
}

/// [`add_selection`], asking about nested repositories only when a user can answer.
pub(crate) async fn add_from_terminal(
    ctx: &crate::exec::Ctx,
    overlay: &crate::overlays::Overlay,
    selections: Vec<PathBuf>,
    dry_run: bool,
) -> Result<Added> {
    let interactive = !dry_run && std::io::stdin().is_terminal() && std::io::stderr().is_terminal();
    let mut terminal = Terminal;
    let chooser: Option<&mut dyn Choose> = if interactive {
        Some(&mut terminal)
    } else {
        None
    };
    add_selection(ctx, overlay, selections, chooser, dry_run).await
}

/// Asks which of several items to keep. `defaults` are the pre-checked positions.
pub trait Choose {
    fn choose(&mut self, prompt: &str, labels: &[String], defaults: &[usize])
    -> Result<Vec<usize>>;
}

/// The answers come from the user's terminal.
struct Terminal;

impl Choose for Terminal {
    fn choose(
        &mut self,
        prompt: &str,
        labels: &[String],
        defaults: &[usize],
    ) -> Result<Vec<usize>> {
        Prompts::default()
            .multi_select()
            .search(SearchMode::Typeahead)
            .with_prompt(prompt)
            .items(labels.iter().map(String::as_str).enumerate())
            .defaults(defaults)
            .interact()
            .map_err(|e| anyhow!("selection cancelled: {}", e))
    }
}

/// Add `selections` to the overlay, asking `chooser` about nested repositories first.
///
/// Without a `chooser` nothing is asked: repositories the overlay does not declare are
/// reported and skipped, so a script never waits for an answer.
pub async fn add_selection(
    ctx: &crate::exec::Ctx,
    overlay: &crate::overlays::Overlay,
    selections: Vec<PathBuf>,
    chooser: Option<&mut dyn Choose>,
    dry_run: bool,
) -> Result<Added> {
    let nested = resolve_nested_repositories(ctx, overlay, selections, chooser).await?;
    ingest(&nested.overlay, &nested.ctx, &nested.selections).await?;
    if nested.touched && !dry_run {
        // Hide the added files from each repository's `git status`, as `over git add` does.
        let desired = crate::desired::DesiredTree::build_own(&nested.ctx, &nested.overlay)?;
        crate::git_exclude::reconcile_desired(&desired)?;
    }
    Ok(nested)
}

/// The selection, overlay and context once nested repositories have been decided. Mounting a
/// repository rewrites the descriptor, so later steps must use these, not the ones passed in.
pub struct Added {
    pub(crate) selections: Vec<PathBuf>,
    pub(crate) overlay: crate::overlays::Overlay,
    pub(crate) ctx: crate::exec::Ctx,
    /// Whether files inside a nested repository were selected.
    touched: bool,
}

/// A repository inside a checkout is the user's call: track it (mount it) so its untracked
/// files can be added, or leave it and everything in it alone.
///
async fn resolve_nested_repositories(
    ctx: &crate::exec::Ctx,
    overlay: &crate::overlays::Overlay,
    selections: Vec<PathBuf>,
    chooser: Option<&mut dyn Choose>,
) -> Result<Added> {
    let unchanged = |selections| Added {
        selections,
        overlay: overlay.clone(),
        ctx: ctx.clone(),
        touched: false,
    };
    let found = {
        let (ctx, overlay, selections) = (ctx.clone(), overlay.clone(), selections.clone());
        tokio::task::spawn_blocking(move || {
            crate::stage::nested::discover(&ctx, &overlay, &selections)
        })
        .await??
    };
    if found.is_empty() {
        return Ok(unchanged(selections));
    }
    let Some(chooser) = chooser else {
        for repository in found.iter().filter(|repository| !repository.declared) {
            ui::warn(format!(
                "skipped nested repository '{}'; run `over add` in a terminal to be asked, or `over git mount` to track it",
                repository.path.display()
            ));
        }
        return Ok(unchanged(selections));
    };

    // One question for every repository found, so a directory of many clones is quick to answer.
    let labels: Vec<String> = found
        .iter()
        .map(|repository| {
            let name = crate::utils::short_path(&repository.path.to_string_lossy());
            if repository.declared {
                format!("{name} (tracked)")
            } else {
                name
            }
        })
        .collect();
    let defaults: Vec<usize> = found
        .iter()
        .enumerate()
        .filter(|(_, repository)| repository.declared || !repository.files.is_empty())
        .map(|(index, _)| index)
        .collect();
    let chosen = chooser.choose(
        "Track these repositories? Unselected ones and their files are skipped",
        &labels,
        &defaults,
    )?;
    let (tracked, skipped): (Vec<_>, Vec<_>) = found
        .into_iter()
        .enumerate()
        .partition(|(index, _)| chosen.contains(index));
    let tracked: Vec<_> = tracked
        .into_iter()
        .map(|(_, repository)| repository)
        .collect();
    let skipped: Vec<_> = skipped
        .into_iter()
        .map(|(_, repository)| repository)
        .collect();
    let mut selections = selections;
    selections.retain(|path| !skipped.iter().any(|repository| repository.contains(path)));

    // Mounting changes the overlay's descriptor, so load it again before listing files.
    let mut overlay = overlay.clone();
    let mut ctx = ctx.clone();
    let undeclared: Vec<_> = tracked
        .iter()
        .filter(|repository| !repository.declared)
        .collect();
    for repository in &undeclared {
        let git_repo = git2::Repository::open(&repository.path)
            .with_context(|| format!("failed to open '{}'", repository.path.display()))?;
        crate::mount::mount_repository(
            &ctx.repository,
            &overlay,
            &git_repo,
            &ctx.root,
            false,
            false,
        )
        .await?;
    }
    if !undeclared.is_empty() {
        overlay = ctx.repository.get(&overlay.name)?;
        ctx = ctx.with_overlay(overlay.clone()).resolve_data()?;
    }

    // Its explicit files are added as named; the rest is the user's to pick.
    selections.retain(|path| !tracked.iter().any(|repository| repository.contains(path)));
    for repository in &tracked {
        selections.extend(repository.files.iter().cloned());
        let candidates = {
            let (ctx, overlay, repository) = (ctx.clone(), overlay.clone(), repository.clone());
            tokio::task::spawn_blocking(move || {
                crate::stage::nested::untracked_files(&ctx, &overlay, &repository)
            })
            .await??
        };
        let candidates: Vec<_> = candidates
            .into_iter()
            .filter(|path| !repository.files.contains(path))
            .collect();
        if candidates.is_empty() {
            continue;
        }
        let labels: Vec<String> = candidates
            .iter()
            .map(|path| {
                path.strip_prefix(&repository.path)
                    .unwrap_or(path)
                    .display()
                    .to_string()
            })
            .collect();
        let picked = chooser.choose(
            &format!(
                "Add files from {} (not tracked by the repository)",
                crate::utils::short_path(&repository.path.to_string_lossy())
            ),
            &labels,
            &[],
        )?;
        selections.extend(picked.into_iter().map(|index| candidates[index].clone()));
    }
    Ok(Added {
        selections,
        overlay,
        ctx,
        touched: !tracked.is_empty(),
    })
}

/// Keep both add frontends on the same preflight and symlink import path.
pub(crate) async fn ingest(
    overlay: &crate::overlays::Overlay,
    ctx: &crate::exec::Ctx,
    resolved: &[PathBuf],
) -> Result<()> {
    crate::secrets::validate_ingestion(ctx, overlay, resolved)?;
    crate::desired::content::validate_ingestion(ctx, overlay, resolved)?;
    let (symlinks, regulars): (Vec<_>, Vec<_>) = resolved.iter().partition(|p| p.is_symlink());

    // Validate the entire selection before the first prompt can publish a declaration.
    for symlink_path in &symlinks {
        validate_symlink_ingestion(overlay, symlink_path, ctx)?;
    }
    for symlink_path in &symlinks {
        add_symlink(overlay, symlink_path, ctx)?;
    }

    if !regulars.is_empty() {
        let regular_paths: Vec<PathBuf> = regulars.into_iter().cloned().collect();
        // Context, not a separate warning: the error display already prints the
        // cause chain, so a warning would report the same failure twice.
        overlay
            .add_files(ctx, &regular_paths)
            .await
            .with_context(|| {
                format!(
                    "failed to add to overlay {}",
                    style::overlay(&overlay.name).for_stderr()
                )
            })?;
    }

    Ok(())
}

fn validate_symlink_ingestion(
    overlay: &crate::overlays::Overlay,
    symlink_path: &Path,
    ctx: &Context,
) -> Result<PathBuf> {
    crate::actions::ingest::validate_symlink(overlay, symlink_path, ctx)
}

fn ask_symlink_target(symlink_path: &Path, default_target: String) -> Result<String> {
    let question = format!(
        "Target for {}",
        style::path(symlink_path.display()).for_stderr()
    );
    let prompts = Prompts::for_question(&question);
    prompts
        .input()
        .default(default_target)
        .display_text(&|role, value| match role {
            choisir::theme::DisplayRole::DefaultPreview => crate::utils::short_path(value),
            _ => value.to_owned(),
        })
        .layout(PromptLayout {
            // Keep abbreviated hints separate from the original path accepted on Enter.
            input_default_display: DefaultDisplay::Hint,
            ..Default::default()
        })
        .interact_text()
        .map_err(|e| anyhow!("target input cancelled: {}", e))
}

fn add_symlink(
    overlay: &crate::overlays::Overlay,
    symlink_path: &Path,
    ctx: &crate::exec::Context,
) -> Result<()> {
    let rel_path = validate_symlink_ingestion(overlay, symlink_path, ctx)?;
    if ctx.dry_run {
        ui::info(format!(
            "Would create symlink config {} in overlay",
            style::path(crate::actions::ingest::symlink_config_path(overlay, &rel_path).display()),
        ));
        return Ok(());
    }
    let default_target = imported_symlink_target(symlink_path, &overlay.root, ctx)?;

    // `--force` and a missing terminal both keep the link's own destination.
    let target = if ctx.force || !crate::actions::git::layout::can_prompt(ctx) {
        default_target
    } else {
        ask_symlink_target(symlink_path, default_target)?
    };

    let config_path = crate::actions::ingest::publish_symlink(overlay, &rel_path, target)?;

    ui::info(format!(
        "{} {} {} {}",
        emojis::checkmark(),
        style::heading("Created symlink config"),
        style::path(config_path.display()),
        style::white_b("in overlay"),
    ));

    Ok(())
}

fn imported_symlink_target(
    symlink_path: &Path,
    overlay_root: &Path,
    ctx: &Context,
) -> Result<String> {
    let referent = crate::actions::ingest::referent(symlink_path)?;
    Ok(compute_default_target(&referent, overlay_root, &ctx.root))
}

fn compute_default_target(link_target: &Path, overlay_root: &Path, home: &Path) -> String {
    if let Ok(rel) = link_target.strip_prefix(overlay_root) {
        return rel.to_string_lossy().to_string();
    }

    if let Ok(rel) = link_target.strip_prefix(home) {
        return format!("~/{}", rel.display());
    }

    link_target.to_string_lossy().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use rstest::rstest;

    #[cfg(unix)]
    #[rstest::rstest]
    #[case("relative")]
    #[case("repository_sibling")]
    #[case("custom_root")]
    #[case("overlay_source")]
    #[case("relative_directory")]
    fn imported_symlink_sidecars_preserve_the_original_referent(#[case] kind: &str) {
        let temp = tempfile::TempDir::new().unwrap();
        let repo_root = temp.path().join("repo");
        let root = temp.path().join("deployment");
        std::fs::create_dir_all(repo_root.join("ov")).unwrap();
        std::fs::create_dir_all(root.join("nested")).unwrap();
        let referent = match kind {
            "repository_sibling" => repo_root.join("sibling"),
            "overlay_source" => repo_root.join("ov/source"),
            _ => root.join("referent"),
        };
        if kind == "relative_directory" {
            std::fs::create_dir(&referent).unwrap();
            std::fs::write(referent.join("child"), "original").unwrap();
        } else {
            std::fs::write(&referent, "original").unwrap();
        }
        let raw_target = if kind.starts_with("relative") {
            PathBuf::from("../referent")
        } else {
            referent.clone()
        };
        let link = root.join("nested/link");
        std::os::unix::fs::symlink(&raw_target, &link).unwrap();
        let repo = Repository::new(repo_root.clone());
        let overlay = repo.get("ov").unwrap();
        let ctx = Context::builder()
            .repository(repo)
            .root(root.clone())
            .build();
        let encoded = imported_symlink_target(&link, &overlay.root, &ctx).unwrap();
        match kind {
            "custom_root" | "relative" | "relative_directory" => assert_eq!(encoded, "~/referent"),
            "repository_sibling" => assert_eq!(encoded, referent.to_string_lossy()),
            _ => assert_eq!(encoded, "source"),
        }
        let relative = validate_symlink_ingestion(&overlay, &link, &ctx).unwrap();
        crate::actions::ingest::publish_symlink(&overlay, &relative, encoded).unwrap();
        let tree = crate::desired::DesiredTree::build_own(&ctx, &overlay).unwrap();
        assert!(tree.entries().iter().any(|entry| entry.target == link && matches!(&entry.intent,
            crate::desired::MaterializationIntent::SymlinkFile { source, .. }
            | crate::desired::MaterializationIntent::SymlinkDirectory { source, .. } if source == &referent)));
        assert_eq!(std::fs::read_link(link).unwrap(), raw_target);
        let content = if kind == "relative_directory" {
            referent.join("child")
        } else {
            referent
        };
        assert_eq!(std::fs::read_to_string(content).unwrap(), "original");
    }

    #[cfg(unix)]
    #[rstest::rstest]
    #[case("secret", false)]
    #[case("over.toml", false)]
    #[case("directory", true)]
    fn refused_symlink_ingestion_leaves_sources_and_declarations_untouched(
        #[case] name: &str,
        #[case] directory: bool,
    ) {
        let temp = tempfile::TempDir::new().unwrap();
        let repo_root = temp.path().join("repo");
        let root = temp.path().join("target");
        std::fs::create_dir_all(repo_root.join("ov")).unwrap();
        std::fs::create_dir(&root).unwrap();
        std::fs::write(repo_root.join("ov/.overignore"), "secret\n*.pem\n").unwrap();
        let referent = temp.path().join("referent");
        if directory {
            std::fs::create_dir(&referent).unwrap();
            std::fs::write(referent.join("private.pem"), "private").unwrap();
        } else {
            std::fs::write(&referent, "private").unwrap();
        }
        let link = root.join(name);
        std::os::unix::fs::symlink(&referent, &link).unwrap();
        let repo = Repository::new(repo_root.clone());
        let overlay = repo.get("ov").unwrap();
        let ctx = Context::builder()
            .repository(repo)
            .root(root)
            .dry_run(true)
            .build();
        let result = add_symlink(&overlay, &link, &ctx);
        assert!(result.is_err(), "ingestion must reject {name}");
        assert_eq!(std::fs::read_link(&link).unwrap(), referent);
        assert!(!overlay.root.join(format!("{name}.link.toml")).exists());
        assert_eq!(std::fs::read_dir(&overlay.root).unwrap().count(), 1);
    }

    const OVERLAY: &str = "/home/user/.over/myoverlay";

    #[rstest]
    #[case::inside_overlay(
        OVERLAY,
        "/home/user/.over/myoverlay/subdir/file.txt",
        "subdir/file.txt"
    )]
    #[case::inside_home(OVERLAY, "/home/user/.config/nvim", "~/.config/nvim")]
    #[case::outside_home(OVERLAY, "/opt/nvim/bin/nvim", "/opt/nvim/bin/nvim")]
    #[case::overlay_is_home("/home/user", "/home/user/.config/nvim", ".config/nvim")]
    #[case::link_to_the_overlay_root(OVERLAY, OVERLAY, "")]
    fn default_targets_are_relative_to_the_overlay_then_to_home(
        #[case] overlay_root: &str,
        #[case] link_target: &str,
        #[case] expected: &str,
    ) {
        let result = compute_default_target(
            Path::new(link_target),
            Path::new(overlay_root),
            Path::new("/home/user"),
        );
        assert_eq!(result, expected);
    }
}
