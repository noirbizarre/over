use std::path::PathBuf;

use anyhow::{Result, anyhow, bail};
use clap::Args;
use dirs::home_dir;

use crate::cli::CLI;
use crate::commit::{self, CommitOptions, CommitOutcome};
use crate::desired::{DesiredEntry, DesiredTree};
use crate::exec::Context;
use crate::overlays::{Overlay, Repository};
use crate::selection::CommitSelection;
use crate::ui;
use crate::ui::{emojis, style};

#[derive(Args, Debug)]
pub struct Params {
    #[arg(
        long = "overlay",
        help = "Select the overlay (otherwise infer from paths or active context, then choose interactively)"
    )]
    name: Option<String>,

    #[arg(
        value_name = "PATH",
        help = "Select an overlay name or paths to commit"
    )]
    paths: Vec<PathBuf>,

    #[arg(
        short = 'r',
        long = "target",
        value_name = "TARGET",
        env = "OVER_TARGET",
        help = "Set the target directory (defaults to ~)"
    )]
    root: Option<PathBuf>,

    #[arg(short, long, help = "Commit message")]
    message: Option<String>,

    #[arg(
        long,
        help = "Never prompt; use --message or an auto-generated message"
    )]
    no_prompt: bool,

    #[arg(
        short = 'a',
        long,
        help = "Commit every modified or deleted tracked file, not only staged ones (not `over status --all`, which selects every overlay)"
    )]
    all: bool,
}

pub async fn execute(cli: &CLI, args: &Params) -> Result<()> {
    if cli.debug {
        tracing::debug!(?cli, ?args, "CLI args");
    }

    let home = cli.resolve_home()?;
    let repo = Repository::new(home).collecting_warnings().scoped_loading();
    let root = args
        .root
        .clone()
        .or_else(home_dir)
        .ok_or_else(|| anyhow!("could not determine home directory"))?;

    let ctx = Context::builder()
        .debug(cli.debug)
        .verbose(cli.verbose)
        .no_prompt(args.no_prompt)
        .root(root)
        .repository(repo)
        .build();

    let selection_ctx = ctx.clone();
    let (name, selection_paths) =
        super::common::split_overlay_operand(&ctx, args.name.clone(), args.paths.clone());
    // Naming an overlay captures every current owned change; `--all` does the same for tracked
    // files, with the overlay inferred as usual.
    let named_overlay = name.is_some() && selection_paths.is_empty();
    let whole_overlay = named_overlay || args.all;
    // Operands owned by different overlays select each of them; all share one commit.
    let selections = tokio::task::spawn_blocking(move || {
        super::selection::commit(&selection_ctx, name.as_deref(), &selection_paths)
    })
    .await??;

    let mut units = Vec::with_capacity(selections.len());
    for selection in selections {
        units.push(unit(cli, args, &ctx, selection, named_overlay).await?);
    }
    let prepared = prepare(args, units, whole_overlay).await?;
    // Committing replaces these source edits, so nothing is written before the user agrees.
    confirm_source_edits(&prepared.reverse.ordinary.source_edits, !args.no_prompt)?;
    let outcome = finish(args, prepared).await?;

    if outcome.needs_attention() {
        bail!(
            "one or more virtual checkouts have conflicting files — merge them with \
             `over sync --mergetool` or `over sync --merge` (or take the source version with \
             `over restore FILE`), mark merged files resolved with `over add FILE`, then re-run \
             `over commit`"
        );
    }

    Ok(())
}

/// One selected overlay with the paths it owns, resolved and validated.
struct Unit {
    overlay: Overlay,
    ctx: std::sync::Arc<Context>,
    target: PathBuf,
    entries: Vec<DesiredEntry>,
    paths: Vec<PathBuf>,
}

/// Everything the single commit needs, gathered before anything is written.
struct Prepared {
    units: Vec<Unit>,
    options: CommitOptions,
    pending_paths: Vec<commit::PendingChange>,
    conflicting_files: Vec<PathBuf>,
    snapshot: commit::Snapshot,
    reverse: commit::reverse_patch::Prepared,
}

/// Resolve one overlay's checkout entries and operand paths.
async fn unit(
    cli: &CLI,
    args: &Params,
    ctx: &Context,
    selection: CommitSelection,
    named_overlay: bool,
) -> Result<Unit> {
    let overlay = selection.overlay;
    if cli.debug {
        tracing::debug!(?overlay, "resolved overlay");
    }

    let ctx = ctx.with_overlay(overlay.clone()).resolve_data()?;
    let target = overlay.resolve_target(&ctx)?;
    let ctx = ctx.with_resolved_overlay(overlay.name.clone(), target.to_string_lossy().to_string());

    // This overlay's own entries only — never a `uses` dependency's: that
    // content belongs to a different overlay (and possibly a different
    // source repository entirely), which the user didn't name here.
    let prepared_ctx = ctx.clone();
    let prepared_overlay = overlay.clone();
    let desired = tokio::task::spawn_blocking(move || {
        DesiredTree::build_commit(&prepared_ctx, &prepared_overlay)
    })
    .await??;
    // Metadata inheritance may load dependencies, but their diagnostics belong to their own commands.
    for warning in ctx
        .repository
        .warnings
        .warnings()
        .into_iter()
        .filter(|warning| {
            warning
                .file
                .parent()
                .is_some_and(|directory| overlay.root.starts_with(directory))
        })
    {
        tracing::warn!(
            "{}: {}; {}",
            warning.file.display(),
            warning.message.plain(),
            warning.hint.plain()
        );
    }
    let checkout_entries: Vec<_> = desired
        .entries()
        .iter()
        .filter(|e| e.intent.is_virtual_checkout())
        .collect();

    if checkout_entries.is_empty() {
        bail!(
            "overlay {} is not checkout-materialized (no `checkout` materialization rule \
             applies) — nothing for `over commit` to do",
            style::overlay(&overlay.name).for_stderr(),
        );
    }

    let entries: Vec<_> = checkout_entries.into_iter().cloned().collect();
    let cwd = ctx.absolute_path(std::path::Path::new("."))?;
    let physical_source = crate::overlays::mapping::physical(&overlay.root)?;
    let routing = overlay.resolve_mappings(&ctx)?;
    let contextual = cwd.starts_with(&overlay.root)
        || cwd.starts_with(&physical_source)
        || !matches!(
            routing.reverse(&cwd)?,
            crate::overlays::mapping::ReverseResolution::Absent
        );
    let anchor = if contextual { &cwd } else { &overlay.root };
    let mut paths = selection
        .paths
        .iter()
        .map(|path| -> Result<_> {
            let path = crate::overlays::mapping::absolute(&anchor.join(path))?;
            if path.starts_with(&overlay.root) {
                return Ok(path);
            }
            let location = crate::overlays::mapping::location(&path)?;
            if let Ok(relative) = location.strip_prefix(&physical_source) {
                return Ok(overlay.root.join(relative));
            }
            match routing.reverse(&path)? {
                crate::overlays::mapping::ReverseResolution::Unique(found) => {
                    Ok(routing.target_for(&found.source))
                }
                crate::overlays::mapping::ReverseResolution::Ambiguous(_) => {
                    routing.logical_path_for(&path)?;
                    unreachable!("ambiguous reverse routing returns an error")
                }
                crate::overlays::mapping::ReverseResolution::Absent => Ok(path),
            }
        })
        .collect::<Result<Vec<_>>>()?;
    if named_overlay || (args.all && paths.is_empty()) {
        // A named overlay (or `--all`) captures current contents rather than only staged snapshots.
        // `--all` with explicit paths stays within them.
        paths.push(overlay.root.clone());
    }
    for path in &paths {
        if !path.starts_with(&overlay.root)
            && !entries.iter().any(|entry| {
                entry.target.starts_with(path)
                    || path.strip_prefix(&entry.target).is_ok_and(|relative| {
                        entry
                            .intent
                            .checkout_scope()
                            .owns_target_kind(relative, true)
                    })
            })
        {
            bail!(
                "path {} is outside overlay {}",
                style::path(path.display()).for_stderr(),
                style::overlay(&overlay.name).for_stderr()
            );
        }
    }
    Ok(Unit {
        overlay,
        ctx,
        target,
        entries,
        paths,
    })
}

/// Check what the selected overlays would commit together, without writing anything.
async fn prepare(args: &Params, units: Vec<Unit>, whole_overlay: bool) -> Result<Prepared> {
    // Each unit's paths only match its own entries, so the union selects every overlay's operands
    // without letting one overlay's operand pull in another overlay's files.
    let options = CommitOptions {
        paths: units
            .iter()
            .flat_map(|unit| unit.paths.iter().cloned())
            .collect(),
        all: args.all,
        scoped: units
            .iter()
            .map(|unit| (unit.overlay.root.clone(), unit.paths.clone()))
            .collect(),
        ..Default::default()
    };
    // Only bother asking for a message once we know there's actually
    // something to commit — never prompt for a no-op.
    let preflight_options = options.clone();
    let (units, pending_paths, conflicting_files, snapshot, reverse) =
        tokio::task::spawn_blocking(move || -> Result<_> {
            let _ownership = crate::materialize::virtual_checkout::state::mutation_guard()?;
            let entries: Vec<DesiredEntry> = units
                .iter()
                .flat_map(|unit| unit.entries.iter().cloned())
                .collect();
            commit::reverse_patch::recover(&entries)?;
            let snapshot = commit::snapshot(&entries)?;
            let mut reverse = commit::reverse_patch::Prepared::default();
            for unit in &units {
                let has_generated = unit
                    .entries
                    .iter()
                    .map(crate::materialize::virtual_checkout::state::record_for_entry)
                    .collect::<Result<Vec<_>>>()?
                    .iter()
                    .flatten()
                    .any(|record| record.generated.is_some());
                let rendering = if has_generated {
                    unit.ctx.prepare_rendering(&unit.overlay)?
                } else {
                    unit.ctx.clone()
                };
                reverse.merge(commit::reverse_patch::prepare(
                    &unit.entries,
                    &preflight_options,
                    &rendering,
                    &unit.overlay,
                )?);
            }
            reverse.ordinary =
                commit::ordinary::prepare(&entries, &preflight_options, whole_overlay)?;
            let pending_paths = commit::pending_changes(&entries, &preflight_options, &reverse)?;
            let conflicts = entries
                .iter()
                .map(|entry| {
                    commit::reverse_patch::ordinary_conflicts(
                        entry,
                        preflight_options.paths_for(entry),
                    )
                })
                .collect::<Result<Vec<_>>>()?
                .into_iter()
                .flatten()
                .collect::<Vec<_>>();
            anyhow::ensure!(
                commit::snapshot(&entries)? == snapshot,
                "source HEAD or index changed while preparing the commit; retry the command"
            );
            Ok((units, pending_paths, conflicts, snapshot, reverse))
        })
        .await??;
    Ok(Prepared {
        units,
        options,
        pending_paths,
        conflicting_files,
        snapshot,
        reverse,
    })
}

/// Ask for a message when needed and record the one commit for every selected overlay.
async fn finish(args: &Params, prepared: Prepared) -> Result<CommitOutcome> {
    let Prepared {
        units,
        mut options,
        pending_paths,
        conflicting_files,
        snapshot,
        reverse,
    } = prepared;
    let names = units
        .iter()
        .map(|unit| unit.overlay.name.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    if args.message.is_some()
        || args.no_prompt
        || pending_paths.is_empty()
        || !conflicting_files.is_empty()
    {
        for unit in &units {
            ui::info(format!(
                "{} {} {} {} {}",
                emojis::PACKAGE,
                style::heading("Overlay"),
                style::overlay(&unit.overlay.name),
                style::white_b("->"),
                style::path(unit.target.display()),
            ));
        }
    }
    let entries: Vec<DesiredEntry> = units
        .iter()
        .flat_map(|unit| unit.entries.iter().cloned())
        .collect();
    let outcome = if !conflicting_files.is_empty() {
        CommitOutcome::Blocked { conflicting_files }
    } else if pending_paths.is_empty() {
        if reverse.conflicts.is_empty() {
            CommitOutcome::NothingToCommit
        } else {
            CommitOutcome::ReversePatch {
                oid: None,
                files: 0,
                conflicts: reverse.conflicts,
            }
        }
    } else {
        options.message = resolve_message(args, &names, &pending_paths)?;
        commit::commit_entries_prepared(&entries, &options, Some(snapshot), Some(reverse)).await?
    };
    // One target keeps the familiar line; several overlays are named instead.
    let label = match units.as_slice() {
        [unit] => style::path(unit.target.display()).to_string(),
        _ => names,
    };
    ui::info(format!("  {label} {outcome}"));
    Ok(outcome)
}

/// `--all` commits checkout content over unstaged edits made in the source repository.
/// Interactively the user decides; without a terminal the edits are reported and nothing
/// is committed, because a script cannot answer the question.
fn confirm_source_edits(files: &[PathBuf], prompt_allowed: bool) -> Result<()> {
    use std::io::IsTerminal as _;

    let Some(first) = files.first() else {
        return Ok(());
    };
    let interactive =
        prompt_allowed && std::io::stdin().is_terminal() && std::io::stderr().is_terminal();
    if !interactive {
        // One message per file would repeat the hint; name the first and count the rest.
        let others = files.len() - 1;
        let message = commit::ordinary::source_edit_message(first);
        if others > 0 {
            bail!("{message} ({others} more source file(s) have unstaged edits)");
        }
        bail!("{message}");
    }
    let list = files
        .iter()
        .map(|file| {
            format!(
                "  {}",
                style::path(crate::utils::short_path(&file.to_string_lossy())).for_stderr()
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    let confirmed = ui::prompt::Prompts::default()
        .confirm()
        .with_prompt(format!(
            "These files have unstaged edits in the source repository checkout (not in the \
             virtual checkout). Committing replaces them with the checkout content:\n{list}\nReplace them?"
        ))
        .default(false)
        .interact()
        .map_err(|e| anyhow!("confirmation prompt failed: {}", e))?;
    if !confirmed {
        bail!("commit aborted: unstaged edits in the source repository were kept");
    }
    Ok(())
}

/// `--message` always wins; `--no-prompt` falls through to
/// [`commit::default_message`]'s auto-generated text (by passing `None`
/// through); otherwise ask interactively, allowing an empty answer to mean
/// the same "use the default" (never forces the user to type something
/// just to accept the default).
fn resolve_message(
    args: &Params,
    overlay: &str,
    files: &[commit::PendingChange],
) -> Result<Option<String>> {
    if let Some(message) = &args.message {
        return Ok(Some(message.clone()));
    }
    if args.no_prompt {
        return Ok(None);
    }
    let input = ui::message_input(&ui::commit_summary(overlay, files))
        .map_err(|e| anyhow!("commit message prompt cancelled: {}", e))?;
    Ok(if input.trim().is_empty() {
        None
    } else {
        Some(input)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use assert_fs::TempDir;
    use assert_fs::prelude::*;
    use clap::Parser;
    use git2::Signature;
    use std::fs;

    #[test]
    fn commit_parser_preserves_paths_after_an_explicit_overlay() {
        let cli = CLI::try_parse_from([
            "over",
            "commit",
            "--overlay",
            "work",
            "-m",
            "message",
            "one",
            "two",
            "--",
            "-three",
        ])
        .unwrap();
        let Some(crate::cli::Commands::Commit(args)) = cli.cmd else {
            panic!("expected commit");
        };
        assert_eq!(args.name.as_deref(), Some("work"));
        assert_eq!(args.message.as_deref(), Some("message"));
        assert_eq!(
            args.paths,
            [
                PathBuf::from("one"),
                PathBuf::from("two"),
                PathBuf::from("-three")
            ]
        );
    }

    fn make_cli(home: PathBuf) -> CLI {
        CLI::parse_from(vec!["over", "--home", home.to_str().unwrap()])
    }

    #[rstest::rstest]
    #[case("source")]
    #[case("target")]
    #[case("index")]
    #[case("HEAD")]
    #[case("generated_ref")]
    #[tokio::test]
    async fn changed_reverse_patch_inputs_require_preparing_a_new_commit(#[case] changed: &str) {
        let _xdg = isolate_xdg_state();
        let tmp = TempDir::new().unwrap();
        let source = tmp.path().join("app");
        let target = tmp.path().join("target");
        fs::create_dir(&source).unwrap();
        fs::write(
            source.join("over.yaml"),
            "mode: checkout\nrules: [{path: '*.jinja', template: true, strip_extension: true}]\n",
        )
        .unwrap();
        fs::write(
            source.join("config.jinja"),
            "host={{ machine.os }}\nliteral=old\n",
        )
        .unwrap();
        init_committed_repo(&source);
        let repository = Repository::new(tmp.path().into());
        let overlay = repository.get("app").unwrap();
        let ctx = Context::builder()
            .root(target.clone())
            .repository(repository)
            .overlay(overlay.clone())
            .build();
        overlay.apply(&ctx).await.unwrap();
        fs::write(
            target.join("config"),
            fs::read_to_string(target.join("config"))
                .unwrap()
                .replace("literal=old", "literal=edited"),
        )
        .unwrap();
        let desired = DesiredTree::build_commit(&ctx, &overlay).unwrap();
        let entries: Vec<_> = desired
            .entries()
            .iter()
            .filter(|entry| entry.intent.is_virtual_checkout())
            .cloned()
            .collect();
        let options = CommitOptions::default();
        let expected = commit::snapshot(&entries).unwrap();
        let rendering = ctx.prepare_rendering(&overlay).unwrap();
        let reverse =
            commit::reverse_patch::prepare(&entries, &options, &rendering, &overlay).unwrap();
        assert_eq!(reverse.files.len(), 1);
        let repo = git2::Repository::open(&source).unwrap();
        let reference = repo
            .references_glob("refs/over/generated/*")
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .name()
            .unwrap()
            .to_owned();
        match changed {
            "source" => fs::write(source.join("config.jinja"), "independent source").unwrap(),
            "target" => fs::write(target.join("config"), "later rendered edit").unwrap(),
            "index" => {
                let mut index = repo.index().unwrap();
                let entry = index
                    .get_path(std::path::Path::new("config.jinja"), 0)
                    .unwrap();
                index
                    .add_frombuffer(&entry, b"independent staged edit")
                    .unwrap();
                index.write().unwrap();
            }
            "HEAD" => {
                let parent = repo.head().unwrap().peel_to_commit().unwrap();
                let signature = repo.signature().unwrap();
                repo.commit(
                    Some("HEAD"),
                    &signature,
                    &signature,
                    "concurrent commit",
                    &parent.tree().unwrap(),
                    &[&parent],
                )
                .unwrap();
            }
            "generated_ref" => {
                repo.reference(
                    &reference,
                    repo.head().unwrap().target().unwrap(),
                    true,
                    "concurrent ref update",
                )
                .unwrap();
            }
            _ => unreachable!(),
        }
        let head = repo.head().unwrap().target();
        let generated = repo.refname_to_id(&reference).unwrap();
        let index = fs::read(repo.path().join("index")).unwrap();
        let source_before = fs::read(source.join("config.jinja")).unwrap();
        let target_before = fs::read(target.join("config")).unwrap();
        let error =
            commit::commit_entries_prepared(&entries, &options, Some(expected), Some(reverse))
                .await
                .unwrap_err();
        assert!(error.to_string().contains("changed"), "{error:#}");
        assert_eq!(repo.head().unwrap().target(), head);
        assert_eq!(repo.refname_to_id(&reference).unwrap(), generated);
        assert_eq!(fs::read(repo.path().join("index")).unwrap(), index);
        assert_eq!(
            fs::read(source.join("config.jinja")).unwrap(),
            source_before
        );
        assert_eq!(fs::read(target.join("config")).unwrap(), target_before);
    }

    /// Points `$XDG_STATE_HOME` at a fresh, writable temp dir for the
    /// duration of the returned guard's lifetime — `execute` runs the real
    /// `over commit` command end to end, which persists
    /// `VirtualCheckoutState` via the real, non-injectable
    /// `XdgDirs::new()`, so every test here must isolate this or it
    /// silently pollutes the real
    /// `$XDG_STATE_HOME/over/virtual_checkout.toml`.
    ///
    /// # Safety
    /// `env::set_var` is only unsound when other threads read/write the
    /// process environment concurrently; `cargo nextest` runs each test in
    /// its own process, matching `xdg::tests`' own `set_env` justification.
    fn isolate_xdg_state() -> TempDir {
        let tmp = TempDir::new().unwrap();
        unsafe {
            std::env::set_var("XDG_STATE_HOME", tmp.path());
        }
        tmp
    }

    fn params(name: Option<&str>, root: PathBuf, message: Option<&str>) -> Params {
        Params {
            name: name.map(String::from),
            paths: Vec::new(),
            root: Some(root),
            message: message.map(String::from),
            no_prompt: message.is_none(),
            all: false,
        }
    }

    fn init_committed_repo(path: &std::path::Path) {
        let repo = git2::Repository::init(path).unwrap();
        let mut cfg = repo.config().unwrap();
        cfg.set_str("user.name", "Test").unwrap();
        cfg.set_str("user.email", "test@test.com").unwrap();
        drop(cfg);
        let sig = Signature::now("Test", "test@test.com").unwrap();
        let mut index = repo.index().unwrap();
        index
            .add_all(["*"].iter(), git2::IndexAddOption::DEFAULT, None)
            .unwrap();
        index.write().unwrap();
        let tree_id = index.write_tree().unwrap();
        {
            let tree = repo.find_tree(tree_id).unwrap();
            repo.commit(Some("HEAD"), &sig, &sig, "initial", &tree, &[])
                .unwrap();
        }
    }

    #[tokio::test]
    async fn commit_non_checkout_overlay_errors() {
        let _xdg = isolate_xdg_state();
        let tmp = TempDir::new().unwrap();
        let root = tmp.child("root");
        root.create_dir_all().unwrap();
        let ov = tmp.path().join("plain");
        fs::create_dir_all(&ov).unwrap();
        fs::write(ov.join("over.toml"), "target = \"~\"").unwrap();

        let cli = make_cli(tmp.path().to_path_buf());
        let result = execute(
            &cli,
            &params(Some("plain"), root.path().to_path_buf(), Some("msg")),
        )
        .await;
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn commit_end_to_end_records_a_commit_in_the_source_repository() {
        let _xdg = isolate_xdg_state();
        let tmp = TempDir::new().unwrap();
        let ov = tmp.path().join("dotfiles");
        fs::create_dir_all(&ov).unwrap();
        fs::write(ov.join("over.toml"), "target = \"~\"\nmode = \"checkout\"").unwrap();
        fs::write(ov.join("a.txt"), "original\n").unwrap();
        init_committed_repo(&ov);

        let root = tmp.child("root");
        root.create_dir_all().unwrap();

        // Materialize the virtual checkout first (mirrors `over apply`).
        let repo = Repository::new(tmp.path().to_path_buf());
        let overlay = repo.get("dotfiles").unwrap();
        let ctx = Context::builder()
            .root(root.path().to_path_buf())
            .repository(repo)
            .overlay(overlay.clone())
            .build();
        overlay.apply(&ctx).await.unwrap();

        assert!(!root.path().join(".git").exists());
        assert_eq!(
            fs::read_to_string(root.path().join("a.txt")).unwrap(),
            "original\n"
        );

        fs::write(root.path().join("a.txt"), "edited locally\n").unwrap();
        overlay
            .add_files(&ctx, &[root.path().join("a.txt")])
            .await
            .unwrap();

        let cli = make_cli(tmp.path().to_path_buf());
        let result = execute(
            &cli,
            &params(
                Some("dotfiles"),
                root.path().to_path_buf(),
                Some("edit a.txt"),
            ),
        )
        .await;
        assert!(result.is_ok(), "commit should succeed: {:?}", result.err());

        let source_repo = git2::Repository::open(&ov).unwrap();
        let head = source_repo.head().unwrap().peel_to_commit().unwrap();
        assert_eq!(head.message(), Ok("edit a.txt\n"));
        let tree = head.tree().unwrap();
        let blob = tree
            .get_path(std::path::Path::new("a.txt"))
            .unwrap()
            .to_object(&source_repo)
            .unwrap();
        assert_eq!(blob.as_blob().unwrap().content(), b"edited locally\n");
    }

    #[tokio::test]
    async fn commit_with_no_local_changes_reports_nothing_to_commit_and_succeeds() {
        let _xdg = isolate_xdg_state();
        let tmp = TempDir::new().unwrap();
        let ov = tmp.path().join("dotfiles");
        fs::create_dir_all(&ov).unwrap();
        fs::write(ov.join("over.toml"), "target = \"~\"\nmode = \"checkout\"").unwrap();
        fs::write(ov.join("a.txt"), "original\n").unwrap();
        init_committed_repo(&ov);

        let root = tmp.child("root");
        root.create_dir_all().unwrap();
        let repo = Repository::new(tmp.path().to_path_buf());
        let overlay = repo.get("dotfiles").unwrap();
        let ctx = Context::builder()
            .root(root.path().to_path_buf())
            .repository(repo)
            .overlay(overlay.clone())
            .build();
        overlay.apply(&ctx).await.unwrap();

        let cli = make_cli(tmp.path().to_path_buf());
        let result = execute(
            &cli,
            &params(Some("dotfiles"), root.path().to_path_buf(), None),
        )
        .await;
        assert!(result.is_ok());
    }

    #[tokio::test]
    async fn commit_no_prompt_with_no_message_uses_an_auto_generated_message() {
        let _xdg = isolate_xdg_state();
        let tmp = TempDir::new().unwrap();
        let ov = tmp.path().join("dotfiles");
        fs::create_dir_all(&ov).unwrap();
        fs::write(ov.join("over.toml"), "target = \"~\"\nmode = \"checkout\"").unwrap();
        fs::write(ov.join("a.txt"), "original\n").unwrap();
        init_committed_repo(&ov);

        let root = tmp.child("root");
        root.create_dir_all().unwrap();
        let repo = Repository::new(tmp.path().to_path_buf());
        let overlay = repo.get("dotfiles").unwrap();
        let ctx = Context::builder()
            .root(root.path().to_path_buf())
            .repository(repo)
            .overlay(overlay.clone())
            .build();
        overlay.apply(&ctx).await.unwrap();

        // A real local change, but no `--message` and `--no-prompt` set —
        // must fall through to `commit::default_message` rather than
        // reaching the interactive prompt.
        fs::write(root.path().join("a.txt"), "edited\n").unwrap();
        overlay
            .add_files(&ctx, &[root.path().join("a.txt")])
            .await
            .unwrap();

        let cli = make_cli(tmp.path().to_path_buf());
        let result = execute(
            &cli,
            &params(Some("dotfiles"), root.path().to_path_buf(), None),
        )
        .await;
        assert!(result.is_ok(), "commit should succeed: {:?}", result.err());

        let source_repo = git2::Repository::open(&ov).unwrap();
        let head = source_repo.head().unwrap().peel_to_commit().unwrap();
        // `commit::default_message`'s own wording — asserting the exact
        // text here would couple this test too tightly to that module's
        // implementation detail, so just confirm *a* message landed.
        assert!(head.message().unwrap_or_default().contains("file"));
    }

    #[tokio::test]
    async fn commit_with_a_conflicting_file_fails_and_leaves_it_untouched() {
        let _xdg = isolate_xdg_state();
        let tmp = TempDir::new().unwrap();
        let ov = tmp.path().join("dotfiles");
        fs::create_dir_all(&ov).unwrap();
        fs::write(ov.join("over.toml"), "target = \"~\"\nmode = \"checkout\"").unwrap();
        fs::write(ov.join("a.txt"), "original\n").unwrap();
        init_committed_repo(&ov);

        let root = tmp.child("root");
        root.create_dir_all().unwrap();
        let repo = Repository::new(tmp.path().to_path_buf());
        let overlay = repo.get("dotfiles").unwrap();
        let ctx = Context::builder()
            .root(root.path().to_path_buf())
            .repository(repo)
            .overlay(overlay.clone())
            .build();
        overlay.apply(&ctx).await.unwrap();

        // The same file changed on both sides, to different content.
        fs::write(root.path().join("a.txt"), "local edit\n").unwrap();
        fs::write(ov.join("a.txt"), "source edit\n").unwrap();
        let source_repo = git2::Repository::open(&ov).unwrap();
        let sig = Signature::now("Test", "test@test.com").unwrap();
        let mut index = source_repo.index().unwrap();
        index
            .add_all(["*"].iter(), git2::IndexAddOption::DEFAULT, None)
            .unwrap();
        index.write().unwrap();
        let tree_id = index.write_tree().unwrap();
        let tree = source_repo.find_tree(tree_id).unwrap();
        let parent = source_repo.head().unwrap().peel_to_commit().unwrap();
        source_repo
            .commit(
                Some("HEAD"),
                &sig,
                &sig,
                "advance differently",
                &tree,
                &[&parent],
            )
            .unwrap();

        let cli = make_cli(tmp.path().to_path_buf());
        let result = execute(
            &cli,
            &params(Some("dotfiles"), root.path().to_path_buf(), Some("attempt")),
        )
        .await;
        assert!(result.is_err());
        // Untouched: still exactly the local content, never overwritten.
        assert_eq!(
            fs::read_to_string(root.path().join("a.txt")).unwrap(),
            "local edit\n"
        );
    }

    /// Applies `dotfiles` with one tracked file, then edits it in the checkout and,
    /// separately, in the source repository without staging.
    async fn unstaged_source_edit_fixture(tmp: &TempDir) -> (PathBuf, PathBuf) {
        let ov = tmp.path().join("dotfiles");
        fs::create_dir_all(&ov).unwrap();
        fs::write(ov.join("over.toml"), "target = \"~\"\nmode = \"checkout\"").unwrap();
        fs::write(ov.join("a.txt"), "original\n").unwrap();
        init_committed_repo(&ov);

        let root = tmp.child("root");
        root.create_dir_all().unwrap();
        let repo = Repository::new(tmp.path().to_path_buf());
        let overlay = repo.get("dotfiles").unwrap();
        let ctx = Context::builder()
            .root(root.path().to_path_buf())
            .repository(repo)
            .overlay(overlay.clone())
            .build();
        overlay.apply(&ctx).await.unwrap();

        fs::write(root.path().join("a.txt"), "checkout edit\n").unwrap();
        fs::write(ov.join("a.txt"), "source edit\n").unwrap();
        (ov, root.path().to_path_buf())
    }

    #[tokio::test]
    async fn all_without_a_terminal_names_the_source_repository_and_keeps_every_edit() {
        let _xdg = isolate_xdg_state();
        let tmp = TempDir::new().unwrap();
        let (ov, root) = unstaged_source_edit_fixture(&tmp).await;
        let head = git2::Repository::open(&ov)
            .unwrap()
            .head()
            .unwrap()
            .target();
        let mut args = params(Some("dotfiles"), root.clone(), Some("attempt"));
        args.all = true;

        let error = execute(&make_cli(tmp.path().to_path_buf()), &args)
            .await
            .unwrap_err()
            .to_string();

        // The hint is that the edit is in the source repository, not in the checkout.
        assert!(
            error.contains("unstaged edits in the source repository checkout"),
            "{error}"
        );
        assert!(error.contains("not in the virtual checkout"), "{error}");
        assert_eq!(
            fs::read_to_string(ov.join("a.txt")).unwrap(),
            "source edit\n"
        );
        assert_eq!(
            fs::read_to_string(root.join("a.txt")).unwrap(),
            "checkout edit\n"
        );
        assert_eq!(
            git2::Repository::open(&ov)
                .unwrap()
                .head()
                .unwrap()
                .target(),
            head
        );
    }

    #[tokio::test]
    async fn an_unstaged_source_edit_still_blocks_a_commit_without_all() {
        let _xdg = isolate_xdg_state();
        let tmp = TempDir::new().unwrap();
        let (ov, root) = unstaged_source_edit_fixture(&tmp).await;
        let mut args = params(Some("dotfiles"), root, Some("attempt"));
        args.paths = vec![PathBuf::from("a.txt")];

        let result = execute(&make_cli(tmp.path().to_path_buf()), &args).await;

        assert!(result.is_err());
        assert_eq!(
            fs::read_to_string(ov.join("a.txt")).unwrap(),
            "source edit\n"
        );
    }

    #[test]
    fn confirming_without_source_edits_never_asks() {
        assert!(confirm_source_edits(&[], true).is_ok());
    }
}
