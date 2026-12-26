use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
#[cfg(test)]
use std::path::Path;
use std::path::PathBuf;

use anyhow::{Result, anyhow};
use clap::Args;
use dirs::home_dir;

use crate::cli::CLI;
use crate::desired::{DesiredEntry, Provenance};
use crate::exec::Context;
#[cfg(test)]
use crate::overlays::Overlay;
use crate::overlays::Repository;
use crate::status::changes::AttributedChange;
use crate::status::overlay::{
    CompositionNode, Field, InspectionCache, OverlayReport, ResolvedConfiguration, Value,
};
use crate::status::{InspectionDetail, Report, Status};
use crate::ui::{self, emojis, style};

#[derive(Args, Clone, Debug)]
pub struct Params {
    #[arg(
        value_name = "OVERLAY_OR_PATH",
        help = "Check overlays or matching source/target paths (defaults to active context, host_overlay, or all applied overlays)"
    )]
    name: Vec<String>,

    #[arg(
        short = 'r',
        long = "target",
        value_name = "TARGET",
        env = "OVER_TARGET",
        value_parser = crate::cli::common::path_argument,
        help = "Set the target directory (defaults to ~)"
    )]
    root: Option<PathBuf>,

    #[arg(long, help = "Skip dependency operations, retaining dependency data")]
    no_uses: bool,

    #[arg(
        long,
        short,
        help = "Check every applied overlay, retaining configured host_overlay data"
    )]
    all: bool,

    #[arg(short = 's', long, help = "Show stable staged/unstaged file rows only")]
    short: bool,
    #[arg(long, help = "Use sudo to inspect privileged targets")]
    sudo: bool,
}

#[cfg(test)]
async fn execute(cli: &CLI, args: &Params) -> Result<()> {
    execute_with_diagnostic(cli, args, None).await
}

pub async fn execute_with_diagnostic(
    cli: &CLI,
    args: &Params,
    diagnostic: Option<&ui::diagnostic::Diagnostic>,
) -> Result<()> {
    if let Some(log) = diagnostic {
        log.event(&format!(
            "status inspection all={} short={} no_uses={} sudo={}",
            args.all, args.short, args.no_uses, args.sudo
        ))?;
    }
    if cli.debug {
        tracing::debug!(?cli, ?args, "CLI args");
    }
    let short = args.short;
    let home = cli.resolve_home()?;
    let verbose = cli.verbose;
    // Keep synchronous Git/filter/filesystem work off the async executor.
    let output = tokio::task::spawn_blocking({
        let args = args.clone();
        let diagnostic = diagnostic.cloned();
        move || execute_blocking(home, verbose, &args, diagnostic.as_ref())
    })
    .await?;
    if short {
        std::io::stdout().flush()?;
    }
    output
}

fn execute_blocking(
    home: PathBuf,
    verbose: bool,
    args: &Params,
    diagnostic: Option<&ui::diagnostic::Diagnostic>,
) -> Result<()> {
    let _pause = args.short.then(ui::progress::pause).transpose()?;
    // Schema diagnostics belong to lint/doctor; status still propagates load errors.
    let repo = Repository::new(home).collecting_warnings().scoped_loading();
    let root = args
        .root
        .clone()
        .or_else(home_dir)
        .ok_or_else(|| anyhow!("could not determine home directory"))?;

    let (names, paths) = crate::reporting::operands(&repo, &args.name)?;
    anyhow::ensure!(
        !args.all || names.is_empty(),
        "--all cannot be combined with overlay names"
    );
    // Only a listing of the whole collection is narrowed to applied overlays: a name
    // or path asks for exactly what it names, and a host overlay is one overlay.
    let mut whole_collection = false;
    let overlays = match (args.name.is_empty(), args.all) {
        (false, _) if !paths.is_empty() => {
            let mut selected = paths.owners(&repo, &root, args.sudo)?;
            for name in &names {
                if !selected.iter().any(|overlay| &overlay.name == name) {
                    selected.push(repo.get(name)?);
                }
            }
            selected.into_iter().map(Ok).collect()
        }
        (false, _) => names
            .iter()
            .map(|name| repo.get(name).map_err(|error| anyhow!("{error}")))
            .collect(),
        (true, true) => {
            whole_collection = true;
            repo.inspect_overlays()
                .map_err(|error| anyhow!("{error}"))?
        }
        (true, false) => {
            let ctx = Context::builder()
                .read_only(true)
                .privileged_inspection(args.sudo)
                .root(root.clone())
                .repository(repo.clone())
                .build();
            // Drop secret-bearing parser/template causes while preserving diagnostic context.
            match crate::selection::infer_or_host(&ctx).map_err(|error| anyhow!("{error}"))? {
                Some(overlay) => vec![Ok(overlay)],
                None => {
                    whole_collection = true;
                    repo.inspect_overlays()
                        .map_err(|error| anyhow!("{error}"))?
                }
            }
        }
    };
    let (overlays, not_applied) = if whole_collection {
        applied_only(&repo, &root, overlays, args.no_uses)
    } else {
        (overlays, 0)
    };

    if overlays.is_empty() {
        if let Some(log) = diagnostic {
            log.event("status summary overlays=0 failed=0 sudo_suggested=false")?;
        }
        paths.check()?;
        if !args.short {
            ui::literal(if not_applied > 0 {
                "No applied overlays found."
            } else {
                "No overlays found."
            })?;
            write_not_applied_note(not_applied)?;
        }
        return Ok(());
    }

    let mut failed = 0;
    let mut cache = InspectionCache::for_status(args.sudo);
    let mut changes = std::collections::BTreeSet::new();
    let mut snapshots = Vec::new();
    let mut errors = Vec::new();
    let mut suggest_sudo = false;
    for overlay in &overlays {
        let snapshot = overlay
            .as_ref()
            .map_err(|error| anyhow!("{error}"))
            .and_then(|overlay| {
                let path_only = !paths.is_empty() && !names.contains(&overlay.name);
                let root = super::common::overlay_root(args.root.as_deref(), overlay, &root)?;
                OverlayReport::inspect_mode_scoped(
                    &repo,
                    &root,
                    overlay,
                    args.no_uses || path_only,
                    &mut cache,
                    if path_only || (args.short && !paths.is_empty()) {
                        crate::status::overlay::InspectionMode::ShortPaths
                    } else if args.short {
                        crate::status::overlay::InspectionMode::Short
                    } else {
                        crate::status::overlay::InspectionMode::Full
                    },
                    path_only.then_some(&paths),
                )
            });
        match snapshot {
            Ok(mut snapshot) => {
                if !paths.is_empty() {
                    let mut relevant = snapshot.health.is_err();
                    if let Ok(report) = &snapshot.health {
                        for entry in report.entries() {
                            relevant |= paths.entry(&entry.entry);
                        }
                        for failure in &report.inspection_failures {
                            if let Some(entry) = &failure.entry {
                                relevant |= paths.entry(entry);
                            }
                        }
                    }
                    for row in &snapshot.changes {
                        relevant |= paths.matches(
                            Some(&row.git.worktree.join(&row.git.path)),
                            row.destination.as_deref(),
                        );
                    }
                    if !names.contains(&snapshot.configuration.name) {
                        if !relevant {
                            continue;
                        }
                        if let Ok(report) = &mut snapshot.health {
                            report.retain_reporting_paths(&paths);
                        }
                        snapshot.changes.retain(|row| {
                            paths.matches(
                                Some(&row.git.worktree.join(&row.git.path)),
                                row.destination.as_deref(),
                            )
                        });
                    }
                }
                changes.extend(std::mem::take(&mut snapshot.changes));
                match &snapshot.health {
                    Ok(report) => {
                        suggest_sudo |= report.inspection_failures.iter().any(|failure| {
                            matches!(
                                failure.detail,
                                InspectionDetail::Filesystem {
                                    retry_sudo: true,
                                    ..
                                }
                            )
                        });
                        if report.incomplete() {
                            if args.short
                                || (!paths.is_empty()
                                    && !names.contains(&snapshot.configuration.name))
                            {
                                write_short_failure(
                                    &snapshot.configuration.name,
                                    &short_failures(report),
                                )?;
                            }
                            failed += 1;
                        }
                    }
                    Err(error) => {
                        suggest_sudo |= matches!(
                            error.downcast_ref::<InspectionDetail>(),
                            Some(InspectionDetail::Filesystem {
                                retry_sudo: true,
                                ..
                            })
                        );
                        if args.short
                            || (!paths.is_empty() && !names.contains(&snapshot.configuration.name))
                        {
                            write_short_failure(
                                &snapshot.configuration.name,
                                &[render_health_error(error, true)],
                            )?;
                        }
                        failed += 1;
                    }
                }
                if paths.is_empty() || names.contains(&snapshot.configuration.name) {
                    snapshots.push(snapshot);
                }
            }
            Err(error) => {
                if overlays.len() == 1 {
                    return Err(error);
                }
                if args.short {
                    write_diagnostic(&format!("{}\n  {error}\n", check_failed_heading(true)))?;
                } else {
                    errors.push(error.to_string());
                }
                failed += 1;
            }
        }
    }
    if !args.short {
        if snapshots.len() == 1 && errors.is_empty() {
            write_output(&render_overlay(&snapshots[0], &changes, verbose))?;
        } else if !snapshots.is_empty() || !errors.is_empty() {
            write_output(&render_consolidated(&snapshots, &errors, &changes, verbose))?;
        }
    }
    if args.short {
        let mut stdout = std::io::stdout().lock();
        for change in changes
            .into_iter()
            .map(|row| row.git)
            .collect::<BTreeSet<_>>()
        {
            stdout.write_all(change.short()?.as_bytes())?;
        }
    } else {
        write_output(&render_changes(&changes))?;
    }
    if !args.short {
        write_not_applied_note(not_applied)?;
    }
    paths.check()?;
    if let Some(log) = diagnostic {
        log.event(&format!(
            "status summary overlays={} failed={failed} sudo_suggested={}",
            overlays.len(),
            suggest_sudo && !args.sudo
        ))?;
    }
    if suggest_sudo && !args.sudo {
        write_diagnostic(&format!(
            "{} some privileged targets could not be inspected; rerun with `over status --sudo`.\n",
            diagnostic_style(style::yellow("warning:"), true),
        ))?;
    }
    if failed > 0 {
        return Err(super::StatusReportDisplayed.into());
    }
    Ok(())
}

/// Keep the overlays that are applied, used by an applied overlay, or expected to be
/// applied (ADR-034), and count the rest. An overlay that cannot even be loaded is
/// kept: dropping it would hide the failure.
fn applied_only(
    repo: &Repository,
    root: &std::path::Path,
    overlays: Vec<Result<crate::overlays::Overlay>>,
    no_uses: bool,
) -> (Vec<Result<crate::overlays::Overlay>>, usize) {
    // Status runs on a blocking thread of the runtime, so it can wait on doctor's
    // async lookup of the overlays that a checkout record or the host names.
    let expected =
        tokio::runtime::Handle::current().block_on(crate::doctor::expected_overlays(repo, root));
    let listed = crate::applied::listed(repo, root);
    let checkouts = crate::materialize::virtual_checkout::state::state_file()
        .and_then(|file| file.inspect_blocking());
    // This only reads, and probing resolves the same paths for many overlays.
    let _memo = crate::memo::enter();
    let mut wanted = BTreeSet::new();
    for overlay in overlays.iter().flatten() {
        if crate::applied::needs_inspection(repo, root, overlay, &listed, &expected, &checkouts) {
            if no_uses {
                wanted.insert(overlay.name.clone());
            } else {
                // What an applied overlay uses is checked with it, as doctor does.
                wanted.extend(crate::status::overlay::dependency_names(repo, overlay));
            }
        }
    }
    let total = overlays.len();
    let kept: Vec<_> = overlays
        .into_iter()
        .filter(|overlay| {
            overlay
                .as_ref()
                .map_or(true, |overlay| wanted.contains(&overlay.name))
        })
        .collect();
    let omitted = total - kept.len();
    (kept, omitted)
}

/// Say that overlays were left out, so that a short list is not mistaken for a
/// short collection.
fn write_not_applied_note(count: usize) -> Result<()> {
    if count == 0 {
        return Ok(());
    }
    write_output(&format!(
        "{count} overlay(s) are not applied and were not inspected. Name one to inspect it.\n"
    ))
}

fn render_changes(changes: &BTreeSet<AttributedChange>) -> String {
    let mut lines = vec![format!("{} {}", emojis::PENCIL, style::heading("Changes:"))];
    let mut previous = None;
    for row in changes {
        let group = Some(row.owner.as_str());
        if previous != group {
            lines.push(format!("  {}:", style::overlay(&row.owner)));
            previous = group;
        }
        let change = &row.git;
        let (path, is_source) = match &row.destination {
            Some(path) => (change_path(path), false),
            None => (change_path(&change.worktree.join(&change.path)), true),
        };
        // Labels remain explicit in human output; short output combines both columns.
        for (label, state) in [("staged", change.staged), ("unstaged", change.unstaged)] {
            if let Some(state) = state {
                // One parenthesis holds every qualifier, so a source path reads
                // "(source / staged)" rather than two adjacent groups.
                let qualifier = if is_source {
                    format!("source / {label}")
                } else {
                    label.to_string()
                };
                lines.push(format!("    {} {} ({qualifier})", state.symbol(), path));
            }
        }
    }
    if changes.is_empty() {
        lines.push("  none".into());
    }
    lines.push(String::new());
    lines.join("\n")
}

fn change_path(path: &std::path::Path) -> String {
    // Git's slash-separated suffixes can produce mixed separators when joined to a Windows path.
    style::path(crate::overlays::mapping::lexical(path).display()).to_string()
}

fn short_failures(report: &Report) -> Vec<String> {
    let mut messages = Vec::new();
    for failure in &report.inspection_failures {
        let detail = render_inspection_detail(&failure.detail, true);
        messages.push(match &failure.entry {
            // Short diagnostics identify the claim without exposing its source path.
            Some(entry) => format!(
                "{}: {detail}",
                diagnostic_style(style::overlay(claim_owner(entry)), true)
            ),
            None => detail,
        });
    }
    for issue in report
        .git_configuration()
        .iter()
        .filter(|issue| issue.kind == crate::status::configuration::Kind::Inspection)
    {
        messages.push(format!(
            "{} ({}): cannot inspect Git configuration",
            diagnostic_style(style::overlay(&issue.overlay), true),
            diagnostic_style(style::path(issue.repository.display()), true)
        ));
    }
    messages
}

fn issue_heading(label: &str) -> String {
    format!("{} {}", style::red("✘"), style::yellow(label))
}

fn diagnostic_style<T>(label: console::StyledObject<T>, short: bool) -> console::StyledObject<T> {
    if short {
        // Porcelain diagnostics should stay plain in a pipe, even with forced color.
        label
            .for_stderr()
            .force_styling(crate::ui::style::colors_for_terminal(
                crate::ui::style::Stream::Stderr,
            ))
    } else {
        label
    }
}

fn check_failed_heading(short: bool) -> String {
    format!(
        "{} {}",
        diagnostic_style(style::red("✘"), short),
        diagnostic_style(style::yellow("Check failed"), short)
    )
}

fn write_short_failure(overlay: &str, details: &[String]) -> Result<()> {
    let mut lines = vec![format!(
        "{} {}",
        check_failed_heading(true),
        diagnostic_style(style::overlay(overlay), true)
    )];
    lines.extend(details.iter().map(|detail| format!("  {detail}")));
    write_diagnostic(&(lines.join("\n") + "\n"))
}

fn write_diagnostic(message: &str) -> Result<()> {
    let _pause = ui::progress::pause()?;
    let mut stderr = std::io::stderr().lock();
    // The shared check ignores an empty `NO_COLOR`, as the convention says, so every
    // command agrees on when color is off.
    if !style::colors_for_terminal(style::Stream::Stderr) {
        stderr.write_all(console::strip_ansi_codes(message).as_bytes())?;
    } else {
        stderr.write_all(message.as_bytes())?;
    }
    Ok(())
}

fn render_health_error(error: &anyhow::Error, short: bool) -> String {
    error.downcast_ref::<InspectionDetail>().map_or_else(
        || error.to_string(),
        |detail| render_inspection_detail(detail, short),
    )
}

fn render_inspection_detail(detail: &InspectionDetail, short: bool) -> String {
    match detail {
        InspectionDetail::Message(message) => message.clone(),
        InspectionDetail::SourceGit { overlay } => format!(
            "Could not inspect source Git changes for {}",
            diagnostic_style(style::overlay(overlay), short)
        ),
        InspectionDetail::ProtectedDestination {
            path,
            links_into_source,
        } => InspectionDetail::describe_protected_destination(
            diagnostic_style(style::path(path.display()), short),
            *links_into_source,
        ),
        InspectionDetail::Filesystem { path, reason, .. } => {
            format!("Could not inspect {:?}: {reason}", path)
        }
    }
}

fn claim_owner(entry: &DesiredEntry) -> &str {
    match &entry.provenance {
        Provenance::Overlay { overlay, .. }
        | Provenance::Git { overlay, .. }
        | Provenance::PartialSidecar { overlay, .. }
        | Provenance::SymlinkSidecar { overlay, .. } => overlay,
    }
}

fn claim_label(entry: &DesiredEntry) -> String {
    let (owner, source) = match &entry.provenance {
        Provenance::Overlay { overlay, source } => {
            (overlay, style::path(source.display()).to_string())
        }
        Provenance::Git {
            overlay, repo_key, ..
        } => (overlay, format!("git[{repo_key}]")),
        Provenance::PartialSidecar { overlay, config }
        | Provenance::SymlinkSidecar {
            overlay, config, ..
        } => (overlay, style::path(config.display()).to_string()),
    };
    format!(
        "{} ({source} → {})",
        style::overlay(owner),
        style::path(entry.target.display())
    )
}

fn status_group(status: &Status) -> (u8, &'static str) {
    match status {
        Status::Broken => (0, "Broken"),
        Status::Conflict => (1, "Conflict"),
        Status::Missing => (2, "Missing"),
        Status::Modified => (3, "Modified"),
        Status::Locked => (4, "Locked"),
        Status::Behind(_) => (5, "Behind"),
        Status::Ahead(_) => (6, "Ahead"),
        Status::Diverged { .. } => (7, "Diverged"),
        Status::Applied => (8, "Applied"),
    }
}

#[cfg(test)]
fn inspect_overlay(
    repo: &Repository,
    root: &Path,
    overlay: &Overlay,
    no_uses: bool,
) -> Result<OverlayReport> {
    OverlayReport::inspect_overlay(repo, root, overlay, no_uses)
}

fn render_configuration(
    configuration: &ResolvedConfiguration,
    verbose: bool,
    lines: &mut Vec<String>,
) {
    render_field(
        &Field::new(
            "source",
            Value::Path(configuration.source.display().to_string()),
        ),
        2,
        lines,
    );
    render_field(
        &Field::new(
            "target",
            Value::Path(configuration.target.display().to_string()),
        ),
        2,
        lines,
    );
    for field in &configuration.summary {
        if verbose
            || matches!(
                field.key.as_str(),
                "description" | "effective root" | "mode"
            )
        {
            if verbose {
                render_field(field, 2, lines);
            } else {
                let mut concise = field.clone();
                concise.children.clear();
                render_field(&concise, 2, lines);
            }
        }
    }
    if let Some(composition) = &configuration.composition {
        let annotation = if composition.operations_skipped {
            format!(
                " {}",
                style::annotation("(dependency operations skipped; data retained)")
            )
        } else {
            String::new()
        };
        lines.push(format!("  {}{annotation}:", style::key("composition")));
        render_composition_node(&composition.root, "    ", true, lines);
    }
    if verbose {
        for field in &configuration.details {
            render_field(field, 4, lines);
        }
    }
}

fn render_composition_node(
    node: &CompositionNode,
    prefix: &str,
    last: bool,
    lines: &mut Vec<String>,
) {
    let connector = if last { "└─→" } else { "├─→" };
    let annotation = if node.already_shown {
        format!(" {}", style::annotation("(already shown)"))
    } else {
        String::new()
    };
    lines.push(format!(
        "{} {}{annotation}",
        style::annotation(format!("{prefix}{connector}")),
        style::overlay(&node.name)
    ));
    // Continue ancestor branches only while they still have siblings below them.
    let child_prefix = format!("{prefix}{}", if last { "    " } else { "│   " });
    for (index, child) in node.children.iter().enumerate() {
        render_composition_node(
            child,
            &child_prefix,
            index + 1 == node.children.len(),
            lines,
        );
    }
}

fn render_field(field: &Field, indent: usize, lines: &mut Vec<String>) {
    let annotation = field
        .annotation
        .as_ref()
        .map(|value| format!(" {}", style::annotation(format!("({value})"))))
        .unwrap_or_default();
    let values = field
        .values
        .iter()
        .map(|value| match value {
            Value::Text(value) => value.clone(),
            Value::Path(value) => style::path(value).to_string(),
            Value::Overlay(value) => style::overlay(value).to_string(),
            Value::Repository(value) => style::repository(value).to_string(),
            Value::Mode(value) => style::mode(value).to_string(),
        })
        .collect::<String>();
    let values = if values.is_empty() && field.children.is_empty() && field.sequence.is_empty() {
        "none".into()
    } else {
        values
    };
    if field.key.is_empty() {
        lines.push(format!("{:indent$}{values}", ""));
        return;
    }
    lines.push(format!(
        "{:indent$}{}{annotation}:{}{}",
        "",
        style::key(&field.key),
        if values.is_empty() { "" } else { " " },
        values
    ));
    for (index, name) in field.sequence.iter().enumerate() {
        let connector = if index + 1 == field.sequence.len() {
            "└─→"
        } else {
            "├─→"
        };
        lines.push(format!(
            "{:indent$}  {} {}",
            "",
            style::annotation(connector),
            style::overlay(name)
        ));
    }
    for child in &field.children {
        render_field(child, indent + 2, lines);
    }
}

fn render_overlay(
    snapshot: &OverlayReport,
    changes: &BTreeSet<AttributedChange>,
    verbose: bool,
) -> String {
    let mut lines = vec![
        format!(
            "{} {} {}",
            emojis::PACKAGE,
            style::heading("Overlay"),
            style::overlay(&snapshot.configuration.name)
        ),
        format!("{} {}", emojis::TOOLS, style::heading("Configuration:")),
    ];
    render_configuration(&snapshot.configuration, verbose, &mut lines);
    if verbose {
        for dependency in &snapshot.dependencies {
            lines.push(format!(
                "{} {}:",
                style::heading("Dependency"),
                style::overlay(&dependency.name)
            ));
            render_configuration(dependency, true, &mut lines);
        }
    }
    render_health(&snapshot.health, changes, verbose, &mut lines);
    lines.push(String::new());
    lines.join("\n")
}

fn render_consolidated(
    snapshots: &[OverlayReport],
    errors: &[String],
    changes: &BTreeSet<AttributedChange>,
    verbose: bool,
) -> String {
    let mut lines = vec![
        format!("{} {}", emojis::PACKAGE, style::heading("Overlays:")),
        format!("{} {}", emojis::TOOLS, style::heading("Configuration:")),
    ];
    let mut combined = Report::default();
    for snapshot in snapshots {
        lines.push(format!(
            "  {} {}:",
            style::heading("Overlay"),
            style::overlay(&snapshot.configuration.name)
        ));
        let mut fields = Vec::new();
        render_configuration(&snapshot.configuration, verbose, &mut fields);
        lines.extend(fields.into_iter().map(|line| format!("  {line}")));
        if verbose {
            for dependency in &snapshot.dependencies {
                lines.push(format!(
                    "  {} {}:",
                    style::heading("Dependency"),
                    style::overlay(&dependency.name)
                ));
                let mut fields = Vec::new();
                render_configuration(dependency, true, &mut fields);
                lines.extend(fields.into_iter().map(|line| format!("  {line}")));
            }
        }
        match &snapshot.health {
            Ok(report) => combined.merge(report),
            Err(error) => combined.fail(
                None,
                format!(
                    "{}: {}",
                    snapshot.configuration.name,
                    render_health_error(error, false)
                ),
            ),
        }
    }
    for error in errors {
        combined.fail(None, error.clone());
    }
    render_health(&Ok(combined), changes, verbose, &mut lines);
    lines.push(String::new());
    lines.join("\n")
}

/// The files of a checkout that were edited in the target and in the source, one
/// line each. Without them the user learns that a conflict exists but not where.
fn conflict_lines(entry: &DesiredEntry, changes: &BTreeSet<AttributedChange>) -> Vec<String> {
    use crate::status::changes::FileState;
    let owner = claim_owner(entry);
    let mut lines = Vec::new();
    for row in changes {
        let Some(destination) = &row.destination else {
            continue;
        };
        if row.owner != owner
            || row.git.staged != Some(FileState::Unmerged)
            || !destination.starts_with(&entry.target)
        {
            continue;
        }
        lines.push(format!(
            "{} {}",
            change_path(destination),
            style::annotation(format!(
                "(source: {})",
                change_path(&row.git.worktree.join(&row.git.path))
            ))
        ));
    }
    lines
}

fn render_health(
    health: &Result<Report>,
    changes: &BTreeSet<AttributedChange>,
    verbose: bool,
    lines: &mut Vec<String>,
) {
    let reconciliation = format!(
        "{} {}",
        emojis::TRAFFIC_LIGHT,
        style::heading("Reconciliation:")
    );
    match health {
        Ok(report) => {
            lines.push(format!(
                "{reconciliation} {}: {}",
                if report.incomplete() {
                    style::yellow("Incomplete").to_string()
                } else if report.needs_attention() {
                    style::yellow("Needs attention").to_string()
                } else {
                    style::green("Fully applied").to_string()
                },
                report.counts()
            ));
            let mut groups = BTreeMap::<_, Vec<_>>::new();
            for (entry, reason) in report.entries().iter().zip(&report.reasons) {
                if verbose || entry.status.needs_attention() {
                    groups
                        .entry(status_group(&entry.status))
                        .or_default()
                        .push((entry, reason));
                }
            }
            for ((_, label), rows) in groups {
                let heading = if rows[0].0.status.needs_attention() {
                    issue_heading(label)
                } else {
                    style::green(format!("✔ {label}")).to_string()
                };
                lines.push(format!("  {heading}"));
                for (entry, reason) in rows {
                    lines.push(format!("    {}", claim_label(&entry.entry)));
                    let detail = match &entry.status {
                        Status::Locked => Some("set OVER_SECRET to verify".into()),
                        Status::Ahead(n) => Some(format!("{n} ahead")),
                        Status::Behind(n) => Some(format!("{n} behind")),
                        Status::Diverged { ahead, behind } => {
                            Some(format!("{ahead} ahead, {behind} behind"))
                        }
                        _ => reason.map(|reason| match reason {
                            crate::status::Reason::Text(text) => text.to_owned(),
                            crate::status::Reason::MissingCheckoutSetup => format!(
                                "Checkout setup is missing. Run {} for this overlay.",
                                style::command("over apply")
                            ),
                        }),
                    };
                    if let Some(detail) = detail {
                        lines.push(format!("      {detail}"));
                    }
                    if entry.status == Status::Conflict {
                        let files = conflict_lines(&entry.entry, changes);
                        if !files.is_empty() {
                            lines.push(
                                "      Edited in the target and in the source since the last sync:"
                                    .to_string(),
                            );
                            lines.extend(files.into_iter().map(|file| format!("        {file}")));
                            lines.push(format!(
                                "      Merge with {} or {} (conflict markers), then stage the file with {}. {} shows both sides; {} takes the source version.",
                                style::command("over sync --mergetool"),
                                style::command("over sync --merge"),
                                style::command("over add FILE"),
                                style::command("over diff"),
                                style::command("over restore FILE"),
                            ));
                        }
                    }
                }
            }
            if !report.inspection_failures.is_empty() {
                lines.push(format!("  {}", check_failed_heading(false)));
                for failure in &report.inspection_failures {
                    let detail = render_inspection_detail(&failure.detail, false);
                    if let Some(entry) = &failure.entry {
                        lines.push(format!("    {}", claim_label(entry)));
                        lines.push(format!("      {detail}"));
                    } else {
                        lines.push(format!("    {detail}"));
                    }
                }
            }
            // A file that Git and an overlay both track is a conflict between two
            // owners, not a missing Git setting, so it gets its own section.
            let (conflicts, configuration): (Vec<_>, Vec<_>) = report
                .git_configuration()
                .iter()
                .cloned()
                .partition(|issue| {
                    issue.kind == crate::status::configuration::Kind::TrackedConflict
                });
            if !conflicts.is_empty() {
                lines.push(format!(
                    "{} {}",
                    emojis::warning(),
                    style::heading("Tracked by Git and managed by over:")
                ));
                lines.push(crate::status::configuration::grouped(&conflicts));
            }
            if !configuration.is_empty() {
                lines.push(format!(
                    "{} {}",
                    emojis::LINK,
                    style::heading("Git configuration:")
                ));
                lines.push(crate::status::configuration::grouped(&configuration));
            }
        }
        Err(error) => {
            lines.push(format!("{reconciliation} {}", style::yellow("Incomplete")));
            lines.push(format!("  {}", check_failed_heading(false)));
            lines.push(format!("    {}", render_health_error(error, false)));
        }
    }
}

fn write_output(output: &str) -> Result<()> {
    let _pause = ui::progress::pause()?;
    // Even forced console color must not leak ANSI escapes into captured status.
    if !style::colors_for_terminal(style::Stream::Stdout) {
        ui::literal(console::strip_ansi_codes(output))
    } else {
        ui::literal(output)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use assert_fs::TempDir;
    use assert_fs::prelude::*;
    use clap::Parser;
    use std::fs;
    use std::path::PathBuf;

    fn make_cli(home: PathBuf) -> CLI {
        CLI::parse_from(vec!["over", "--home", home.to_str().unwrap()])
    }

    fn params(name: Option<&str>, root: PathBuf) -> Params {
        Params {
            name: name.into_iter().map(String::from).collect(),
            root: Some(root),
            no_uses: false,
            all: false,
            short: false,
            sudo: false,
        }
    }

    #[test]
    fn rendering_a_collected_overlay_report_never_reopens_its_source_or_target() {
        let tmp = TempDir::new().unwrap();
        tmp.child("ov/over.yaml")
            .write_str("target: '~/target'\nuses: [base]")
            .unwrap();
        tmp.child("base/over.yaml")
            .write_str("target: '~/base'")
            .unwrap();
        tmp.child("ov/file").write_str("managed").unwrap();
        let repo = Repository::new(tmp.path().to_owned());
        let overlay = repo.get("ov").unwrap();
        let snapshot = inspect_overlay(&repo, &tmp.path().join("home"), &overlay, false).unwrap();
        let before = render_overlay(&snapshot, &BTreeSet::new(), true);
        let plain = console::strip_ansi_codes(&before);
        assert!(plain.starts_with(&format!("{} Overlay ov\n", emojis::PACKAGE)));
        assert!(plain.contains(&format!("{} Configuration:", emojis::TOOLS)));
        assert!(plain.contains(&format!("{} Reconciliation:", emojis::TRAFFIC_LIGHT)));
        assert!(plain.contains("composition:\n    └─→ ov\n        └─→ base\n"));
        tmp.close().unwrap();
        assert_eq!(render_overlay(&snapshot, &BTreeSet::new(), true), before);
    }

    #[test]
    fn structured_fields_preserve_punctuation_and_indent_metadata_and_sequences() {
        let field = Field {
            key: "uses".into(),
            annotation: Some("scope: /source:with;punctuation/over.yaml".into()),
            values: Vec::new(),
            sequence: vec!["apps/first".into(), "apps/second".into()],
            children: Vec::new(),
        };
        let mut lines = Vec::new();
        render_field(&field, 2, &mut lines);
        let mut git = Field::new("git", Value::Repository("project".into()));
        git.values
            .extend([Value::Text(" → ".into()), Value::Path("/target:a;b".into())]);
        git.children
            .push(Field::new("configuration", Value::Text("present".into())));
        render_field(&git, 2, &mut lines);
        assert_eq!(
            console::strip_ansi_codes(&lines.join("\n")),
            concat!(
                "  uses (scope: /source:with;punctuation/over.yaml):\n",
                "    ├─→ apps/first\n",
                "    └─→ apps/second\n",
                "  git: project → /target:a;b\n",
                "    configuration: present",
            )
        );
    }

    #[tokio::test]
    async fn status_empty_repository() {
        if crate::cli::common::run_in_isolated_process() {
            return;
        }
        let tmp = TempDir::new().unwrap();
        let cli = make_cli(tmp.path().to_path_buf());
        let result = execute(&cli, &params(None, tmp.path().to_path_buf())).await;
        assert!(result.is_ok());
    }

    #[tokio::test]
    async fn status_missing_overlay_target_reports_missing() {
        if crate::cli::common::run_in_isolated_process() {
            return;
        }
        let tmp = TempDir::new().unwrap();
        let root = tmp.child("root");
        root.create_dir_all().unwrap();
        let ov = tmp.path().join("myoverlay");
        fs::create_dir_all(&ov).unwrap();
        fs::write(ov.join("over.toml"), "target = \"~/sub\"").unwrap();

        let cli = make_cli(tmp.path().to_path_buf());
        let result = execute(&cli, &params(None, root.path().to_path_buf())).await;
        assert!(result.is_ok());
        assert!(!root.path().join("sub").exists());
    }

    #[tokio::test]
    async fn status_named_overlay_only() {
        if crate::cli::common::run_in_isolated_process() {
            return;
        }
        let tmp = TempDir::new().unwrap();
        let root = tmp.child("root");
        root.create_dir_all().unwrap();
        for name in ["first", "second"] {
            let ov = tmp.path().join(name);
            fs::create_dir_all(&ov).unwrap();
            fs::write(ov.join("over.toml"), "target = \"~\"").unwrap();
        }

        let cli = make_cli(tmp.path().to_path_buf());
        let result = execute(&cli, &params(Some("first"), root.path().to_path_buf())).await;
        assert!(result.is_ok());
    }

    #[tokio::test]
    async fn status_unknown_overlay_errors() {
        if crate::cli::common::run_in_isolated_process() {
            return;
        }
        let tmp = TempDir::new().unwrap();
        let root = tmp.child("root");
        root.create_dir_all().unwrap();

        let cli = make_cli(tmp.path().to_path_buf());
        let result = execute(
            &cli,
            &params(Some("does-not-exist"), root.path().to_path_buf()),
        )
        .await;
        assert!(result.is_err());
    }

    /// End-to-end smoke test for #148: a managed target landing inside a
    /// git repository with no `.git/info/exclude` block yet must not
    /// create the block as a side effect; a reported finding is a successful check.
    #[tokio::test]
    async fn status_reports_a_missing_exclude_block_successfully_without_writing() {
        if crate::cli::common::run_in_isolated_process() {
            return;
        }
        let tmp = TempDir::new().unwrap();
        let root = tmp.child("root");
        root.create_dir_all().unwrap();
        git2::Repository::init(root.path()).unwrap();
        let ov = tmp.path().join("dotfiles");
        fs::create_dir_all(&ov).unwrap();
        fs::write(ov.join("over.toml"), "target = \"~\"").unwrap();
        fs::write(ov.join("file.txt"), "content").unwrap();

        let cli = make_cli(tmp.path().to_path_buf());
        let result = execute(&cli, &params(None, root.path().to_path_buf())).await;
        assert!(result.is_ok());

        // `git init` itself pre-populates `info/exclude` with a commented
        // template — assert our own marker never lands in it, rather than
        // asserting non-existence (a false negative).
        let exclude_path = root.path().join(".git/info/exclude");
        let content = fs::read_to_string(&exclude_path).unwrap_or_default();
        assert!(
            !content.contains("over: exclude:"),
            "`over status` must never write to .git/info/exclude:\n{content}"
        );
    }

    #[tokio::test]
    async fn status_conflicting_file_is_reported() {
        if crate::cli::common::run_in_isolated_process() {
            return;
        }
        let tmp = TempDir::new().unwrap();
        let root = tmp.child("root");
        root.create_dir_all().unwrap();
        let ov = tmp.path().join("conflicted");
        fs::create_dir_all(&ov).unwrap();
        fs::write(ov.join("over.toml"), "target = \"~\"").unwrap();
        fs::write(ov.join("file.txt"), "overlay").unwrap();
        fs::write(root.path().join("file.txt"), "existing").unwrap();

        let cli = make_cli(tmp.path().to_path_buf());
        let result = execute(&cli, &params(None, root.path().to_path_buf())).await;
        assert!(result.is_ok());
    }

    #[tokio::test]
    async fn status_multiple_overlays() {
        if crate::cli::common::run_in_isolated_process() {
            return;
        }
        let tmp = TempDir::new().unwrap();
        let root = tmp.child("root");
        root.create_dir_all().unwrap();
        for name in ["alpha", "beta", "gamma"] {
            let ov = tmp.path().join(name);
            fs::create_dir_all(&ov).unwrap();
            fs::write(ov.join("over.toml"), "target = \"~\"").unwrap();
        }

        let cli = make_cli(tmp.path().to_path_buf());
        let result = execute(&cli, &params(None, root.path().to_path_buf())).await;
        assert!(result.is_ok());
    }

    /// An omitted `NAME` narrows to just the configured `host_overlay`
    /// instead of reporting on every overlay (#128).
    #[tokio::test]
    async fn status_host_overlay_narrows_omitted_name() {
        if crate::cli::common::run_in_isolated_process() {
            return;
        }
        let tmp = TempDir::new().unwrap();
        fs::write(tmp.path().join("over.toml"), "host_overlay = \"alpha\"").unwrap();
        let root = tmp.child("root");
        root.create_dir_all().unwrap();
        for name in ["alpha", "beta"] {
            let ov = tmp.path().join(name);
            fs::create_dir_all(&ov).unwrap();
            fs::write(ov.join("over.toml"), "target = \"~\"").unwrap();
        }

        let cli = make_cli(tmp.path().to_path_buf());
        let result = execute(&cli, &params(None, root.path().to_path_buf())).await;
        assert!(result.is_ok());
    }

    /// `--all` recovers today's "every overlay" behavior even when a
    /// `host_overlay` is configured.
    #[tokio::test]
    async fn status_all_flag_overrides_configured_default() {
        if crate::cli::common::run_in_isolated_process() {
            return;
        }
        let tmp = TempDir::new().unwrap();
        fs::write(tmp.path().join("over.toml"), "host_overlay = \"alpha\"").unwrap();
        let root = tmp.child("root");
        root.create_dir_all().unwrap();
        for name in ["alpha", "beta"] {
            let ov = tmp.path().join(name);
            fs::create_dir_all(&ov).unwrap();
            fs::write(ov.join("over.toml"), "target = \"~\"").unwrap();
        }

        let cli = make_cli(tmp.path().to_path_buf());
        let mut p = params(None, root.path().to_path_buf());
        p.all = true;
        let result = execute(&cli, &p).await;
        assert!(result.is_ok());
    }

    /// A `host_overlay` naming a nonexistent overlay is a hard error,
    /// not a silent fallback to "all overlays" (#128).
    #[tokio::test]
    async fn status_misconfigured_host_overlay_errors() {
        if crate::cli::common::run_in_isolated_process() {
            return;
        }
        let tmp = TempDir::new().unwrap();
        fs::write(
            tmp.path().join("over.toml"),
            "host_overlay = \"does-not-exist\"",
        )
        .unwrap();
        let root = tmp.child("root");
        root.create_dir_all().unwrap();

        let cli = make_cli(tmp.path().to_path_buf());
        let result = execute(&cli, &params(None, root.path().to_path_buf())).await;
        assert!(result.is_err());
    }
}
