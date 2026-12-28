use std::collections::BTreeSet;
use std::io::IsTerminal;
use std::path::PathBuf;

use anyhow::{Context, Result, ensure};
use choisir::{
    MultiSelect, MultiSelectItem, MultiSelectRow, RowSpan, SearchMode, SelectItem, SelectionState,
};
use clap::{Args, Subcommand};

use crate::actions::git::config::ConfigValue;
use crate::cli::CLI;
use crate::git_config::{Edits, Settings, Snapshot, escaped, patterns};
use crate::overlays::Repository;
use crate::status::configuration::normalized_key;
use crate::ui;
use crate::ui::prompt::Prompts;

#[derive(Subcommand, Clone, Debug)]
pub enum Commands {
    /// Copy selected live repository settings into their overlay declaration.
    Add(Select),
    /// Show changes from declared overlay settings to live repository settings.
    Diff(Diff),
    /// Remove managed settings from the overlay and the live repository.
    Rm(Remove),
    /// Set a value in both the overlay and the live repository.
    Set(Set),
}

#[derive(Args, Clone, Debug)]
pub struct Target {
    #[arg(short, long, help = "Select the target overlay")]
    overlay: Option<String>,
    #[command(flatten)]
    root: crate::cli::common::TargetRoot,
    #[arg(long, help = "Target the current worktree's private configuration")]
    worktree: bool,
    #[arg(long, help = "Exclude a Git key glob (repeatable)")]
    exclude: Vec<String>,
    #[arg(long, help = "Include settings excluded by persistent ignore rules")]
    no_ignore: bool,

    #[arg(
        long,
        help = "Use sudo to read protected targets while inferring the overlay"
    )]
    sudo: bool,
}

#[derive(Args, Clone, Debug)]
pub struct Select {
    #[command(flatten)]
    target: Target,
    #[arg(help = "Select keys with quoted Git key globs, such as 'wipe.*'")]
    patterns: Vec<String>,
    #[arg(short = 'p', long, help = "Select sections and keys interactively")]
    patch: bool,
    #[arg(
        long,
        conflicts_with = "patterns",
        help = "Select all eligible settings"
    )]
    all: bool,
    #[arg(
        short = 'n',
        long,
        help = "Preview changes without writing configuration"
    )]
    dry_run: bool,
}

#[derive(Args, Clone, Debug)]
pub struct Diff {
    #[command(flatten)]
    target: Target,
    /// Limit the comparison to settings matching these names or patterns
    patterns: Vec<String>,
    #[arg(long, help = "Show changes with the configured Git difftool")]
    difftool: bool,
}

#[derive(Args, Clone, Debug)]
pub struct Set {
    #[command(flatten)]
    target: Target,
    /// Name of the Git setting to write
    key: String,
    /// Value to declare and apply
    #[arg(allow_hyphen_values = true)]
    value: String,
    #[arg(
        long,
        help = "Append to the live value sequence instead of replacing it"
    )]
    append: bool,
    #[arg(
        short = 'n',
        long,
        help = "Preview changes without writing configuration"
    )]
    dry_run: bool,
}

#[derive(Args, Clone, Debug)]
pub struct Remove {
    #[command(flatten)]
    selection: Select,
    #[arg(
        long,
        help = "Remove declarations while retaining live repository values"
    )]
    keep_local: bool,
}

impl Commands {
    /// `diff` and previews write neither the declaration nor the repository.
    fn is_read_only(&self) -> bool {
        match self {
            Self::Add(args) => args.dry_run,
            Self::Diff(_) => true,
            Self::Set(args) => args.dry_run,
            Self::Rm(args) => args.selection.dry_run,
        }
    }

    fn target(&self) -> &Target {
        match self {
            Self::Add(args) => &args.target,
            Self::Diff(args) => &args.target,
            Self::Set(args) => &args.target,
            Self::Rm(args) => &args.selection.target,
        }
    }
}

pub async fn execute(cli: &CLI, command: &Commands) -> Result<()> {
    let home = cli.resolve_home()?;
    let command = command.clone();
    // Discovery, descriptor IO and terminal selection are blocking, unlike outer CLI dispatch.
    tokio::task::spawn_blocking(move || run(home, command)).await?
}

fn run(home: PathBuf, command: Commands) -> Result<()> {
    let repo = super::discover_repo()?;
    let over = Repository::new(home);
    let target = command.target();
    let inspection = super::Inspection {
        sudo: target.sudo,
        dry_run: command.is_read_only(),
    };
    let root = target.root.resolve()?;
    let overlay =
        super::select_overlay(&over, &repo, target.overlay.as_deref(), &root, inspection)?;
    // Selection may run under the default root; the work runs where the overlay was applied.
    let root = crate::cli::common::overlay_root(target.root.root.as_deref(), &overlay, &root)?;
    let logical = super::repo_relative_path(
        &over,
        &overlay,
        &root,
        &super::main_repo_root(&repo)?,
        inspection,
    )?;
    let logical = if logical.as_os_str().is_empty() {
        ".".into()
    } else {
        logical.to_string_lossy().replace('\\', "/")
    };
    let snapshot = Snapshot::load(&overlay, &logical, &repo, target.worktree)?;
    match &command {
        Commands::Diff(args) => {
            let candidates = snapshot
                .desired
                .keys()
                .chain(snapshot.live.keys())
                .cloned()
                .collect();
            let keys = select_keys(&snapshot, &candidates, &args.patterns, target, false)?;
            crate::actions::git::config_diff::present(
                &repo,
                snapshot.diff_inputs(&keys),
                args.difftool,
            )?;
        }
        Commands::Set(args) => {
            // These select which settings to read; `set` names its one key.
            ensure!(
                target.exclude.is_empty() && !target.no_ignore,
                "--exclude and --no-ignore do not apply to over git config set"
            );
            let key = normalized_key(&args.key);
            snapshot.check_editable(&key)?;
            let value = if args.append {
                let mut values = snapshot
                    .live
                    .get(&key)
                    .map(|value| value.values().to_vec())
                    .unwrap_or_default();
                values.push(args.value.clone());
                ConfigValue::Multiple(values)
            } else {
                ConfigValue::Scalar(args.value.clone())
            };
            finish(
                &snapshot,
                Edits::from([(key, Some(value))]),
                true,
                args.dry_run,
            )?;
        }
        Commands::Add(args) => {
            let candidates = snapshot.live.keys().cloned().collect();
            let mut keys = select_keys(&snapshot, &candidates, &args.patterns, target, true)?;
            if args.patch || (args.patterns.is_empty() && !args.all) {
                keys = interactive(&snapshot, &keys)?;
            }
            let edits = keys
                .into_iter()
                .map(|key| {
                    let value = snapshot.live.get(&key).cloned();
                    (key, value)
                })
                .collect();
            finish(&snapshot, edits, false, args.dry_run)?;
        }
        Commands::Rm(args) => {
            let selection = &args.selection;
            ensure!(
                selection.patch || selection.all || !selection.patterns.is_empty(),
                "specify keys, -p, or --all to remove settings"
            );
            let candidates = snapshot.desired.keys().cloned().collect();
            let mut keys = select_keys(&snapshot, &candidates, &selection.patterns, target, true)?;
            if selection.patch {
                keys = interactive(&snapshot, &keys)?;
            }
            let edits = keys.into_iter().map(|key| (key, None)).collect();
            finish(&snapshot, edits, !args.keep_local, selection.dry_run)?;
        }
    }
    Ok(())
}

fn select_keys(
    snapshot: &Snapshot,
    candidates: &BTreeSet<String>,
    includes: &[String],
    target: &Target,
    mutation: bool,
) -> Result<BTreeSet<String>> {
    let include = patterns(includes)?;
    let exclude = patterns(&target.exclude)?;
    let ignored = patterns(if target.no_ignore {
        &[]
    } else {
        &snapshot.ignore
    })?;
    for pattern in includes {
        let matcher = patterns(std::slice::from_ref(pattern))?;
        ensure!(
            candidates.iter().any(|key| matcher.is_match(key)),
            "no settings match {}",
            escaped(pattern)
        );
    }
    let mut keys = BTreeSet::new();
    for key in candidates {
        if !includes.is_empty() && !include.is_match(key) {
            continue;
        }
        if mutation && !snapshot.editable(key) {
            if !includes.is_empty() {
                snapshot.check_editable(key)?;
            }
            continue;
        }
        if exclude.is_match(key) {
            continue;
        }
        if ignored.is_match(key) && !snapshot.desired.contains_key(key) {
            if !includes.is_empty() {
                ui::literal(format!(
                    "Ignored {} (use --no-ignore to include it)",
                    escaped(key)
                ))?;
            }
            continue;
        }
        // Internal settings are excluded even from an unfiltered diff.
        if !mutation && !snapshot.editable(key) && !snapshot.desired.contains_key(key) {
            continue;
        }
        keys.insert(key.clone());
    }
    Ok(keys)
}

fn interactive(snapshot: &Snapshot, keys: &BTreeSet<String>) -> Result<BTreeSet<String>> {
    if keys.is_empty() {
        return Ok(BTreeSet::new());
    }
    ensure!(
        std::io::stdin().is_terminal() && std::io::stderr().is_terminal(),
        "interactive selection requires a terminal; specify patterns or --all"
    );
    let prompts = Prompts::default();
    let selection = selection_groups(&snapshot.desired, &snapshot.live, keys);
    let choices = config_selector(&prompts, selection)
        .interact()
        .context("configuration selection cancelled")?;
    let keys = choices.into_iter().collect();
    let summary = selection_summary(&keys);
    if !summary.is_empty() {
        console::Term::stderr().write_line(&summary)?;
    }
    Ok(keys)
}

struct ConfigSelection {
    items: Vec<MultiSelectItem<String>>,
    // Choisir's stable flattened identities let context stay separate from searchable names.
    context: Vec<SelectionContext>,
}

enum SelectionContext {
    Section(usize),
    Key {
        before: Option<String>,
        after: Option<String>,
    },
}

fn config_selector(prompts: &Prompts, selection: ConfigSelection) -> MultiSelect<'_, String> {
    prompts
        .multi_select()
        .search(SearchMode::Typeahead)
        .with_prompt("Select sections or individual Git settings")
        .choices(selection.items)
        // Context belongs only to the live frame; accepted keys get their own grouped summary.
        .report(false)
        .render_item(move |row| {
            let context = &selection.context[row.index];
            selection_row(row, context)
        })
}

fn selection_row(row: MultiSelectRow<'_>, context: &SelectionContext) -> Vec<RowSpan> {
    let neutral = ui::style::stderr();
    let name = if row.selection == SelectionState::Checked {
        neutral.clone().green()
    } else {
        neutral.clone()
    };
    let marker = match row.selection {
        SelectionState::Unchecked => "⬚",
        SelectionState::Mixed => "◩",
        SelectionState::Checked => "✔",
    };
    let mut spans = vec![
        RowSpan::new(if row.active { "❯ " } else { "  " }, neutral.clone()),
        RowSpan::new(format!("{marker} "), neutral.clone()),
        RowSpan::new(if row.section { "" } else { "  " }, neutral.clone()),
        RowSpan::new(row.label, name).highlight_matches(),
    ];
    match context {
        SelectionContext::Section(count) => {
            spans.push(RowSpan::new(format!(" — {count} keys"), neutral.dim()))
        }
        SelectionContext::Key { before, after } => {
            spans.push(RowSpan::new(
                if before.is_some() {
                    " (managed)"
                } else {
                    " (unmanaged)"
                },
                neutral.clone().dim(),
            ));
            spans.push(RowSpan::new(": ", neutral.clone()));
            if let Some(before) = before {
                spans.push(RowSpan::new(before, neutral.clone()));
                spans.push(RowSpan::new(" → ", neutral.clone()));
            }
            spans.push(match after {
                Some(after) => RowSpan::new(after, neutral),
                None => RowSpan::new("(missing)", neutral.dim()),
            });
        }
    }
    spans
}

fn selection_groups(
    desired: &Settings,
    live: &Settings,
    keys: &BTreeSet<String>,
) -> ConfigSelection {
    let mut sections: std::collections::BTreeMap<&str, BTreeSet<String>> =
        std::collections::BTreeMap::new();
    for key in keys {
        sections
            .entry(key.rsplit_once('.').map_or(key, |(section, _)| section))
            .or_default()
            .insert(key.clone());
    }
    let mut items = Vec::new();
    let mut context = Vec::new();
    for (section, keys) in sections {
        context.push(SelectionContext::Section(keys.len()));
        let mut children = Vec::new();
        for key in keys {
            context.push(SelectionContext::Key {
                before: desired.get(&key).map(|value| escaped(&value.to_string())),
                after: live.get(&key).map(|value| escaped(&value.to_string())),
            });
            let label = escaped(&key);
            children.push(SelectItem::new(key, label));
        }
        items.push(MultiSelectItem::section(
            format!("[{}]", escaped(section)),
            children,
        ));
    }
    ConfigSelection { items, context }
}

fn selection_summary(keys: &BTreeSet<String>) -> String {
    let mut sections = std::collections::BTreeMap::<_, Vec<_>>::new();
    for key in keys {
        let (section, name) = key.rsplit_once('.').unwrap_or((key, key));
        sections.entry(section).or_default().push(name);
    }
    // Full-key ordering can interleave a section with its subsections; group before reporting.
    let mut lines = Vec::new();
    for (section, names) in sections {
        lines.push(format!("[{}]", escaped(section)));
        lines.extend(names.into_iter().map(|name| format!("  {}", escaped(name))));
    }
    lines.join("\n")
}

fn finish(snapshot: &Snapshot, edits: Edits, live: bool, dry_run: bool) -> Result<()> {
    let plan = snapshot.plan(&edits, live)?;
    for file in &plan.files {
        ui::literal(format!(
            "{} {}",
            if dry_run { "Would update" } else { "Update" },
            crate::ui::style::path(file.path.display())
        ))?;
    }
    if dry_run {
        for (key, value) in &edits {
            // Through `ui`, which pauses the progress spinner that would share the line.
            ui::literal(format!(
                "{} {}{}",
                if value.is_some() { "set" } else { "remove" },
                escaped(key),
                value
                    .as_ref()
                    .map(|value| format!(" = {}", escaped(&value.to_string())))
                    .unwrap_or_default()
            ))?;
        }
    } else {
        plan.publish()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use choisir::testing::{Key, ScriptSession};

    use super::*;

    #[test]
    fn section_toggles_check_children_and_allow_individual_exclusions_before_acceptance() {
        let live = Settings::from([
            ("user.email".into(), "mail".into()),
            ("user.name".into(), "name".into()),
        ]);
        let keys = live.keys().cloned().collect();
        let prompts = Prompts::default();
        let mut accept =
            ScriptSession::new([Key::Char(' '), Key::ArrowDown, Key::Char(' '), Key::Enter]);
        let choices = config_selector(&prompts, selection_groups(&Settings::new(), &live, &keys))
            .interact_with_session(&mut accept)
            .unwrap();
        assert_eq!(choices, ["user.name"]);
        let transcript = accept.transcript();
        let frames: Vec<_> = transcript[0]
            .frames()
            .iter()
            .map(|frame| frame.plain_rows().join("\n"))
            .collect();
        assert!(
            frames
                .iter()
                .any(|frame| frame.contains("✔   user.email") && frame.contains("✔   user.name"))
        );
        assert!(frames.iter().any(|frame| frame.contains("◩ [user]")));
        assert_eq!(
            selection_summary(&choices.into_iter().collect()),
            "[user]\n  name"
        );
        let mut cancel = ScriptSession::new([Key::Char(' '), Key::Escape]);
        assert!(
            config_selector(&prompts, selection_groups(&Settings::new(), &live, &keys))
                .interact_with_session(&mut cancel)
                .is_err()
        );
    }

    #[test]
    fn filtering_preserves_section_membership_and_completion_omits_all_context() {
        let live = Settings::from([
            (
                "remote.origin.url".into(),
                "https://example.org/source".into(),
            ),
            ("user.email".into(), "private@example.org".into()),
            ("user.name".into(), "Private Name".into()),
        ]);
        let keys = live.keys().cloned().collect();
        let prompts = Prompts::default();
        let mut session = ScriptSession::new([
            Key::Char('e'),
            Key::Char('m'),
            Key::Char('a'),
            Key::Char('i'),
            Key::Char('l'),
            Key::Char(' '),
            Key::Enter,
        ]);
        let choices = config_selector(&prompts, selection_groups(&Settings::new(), &live, &keys))
            .interact_with_session(&mut session)
            .unwrap();
        assert_eq!(choices, ["user.email", "user.name"]);
        assert_eq!(
            selection_summary(&keys),
            "[remote.origin]\n  url\n[user]\n  email\n  name"
        );
        // Report suppression prevents choisir from repeating contextual values after cleanup.
        let transcript = session.transcript();
        assert!(!transcript[0].operations().iter().any(|record| matches!(
            record.operation(), choisir::testing::OutputOperation::WriteLine(text) if text.contains("Select sections or individual Git settings ·")
        )));
    }

    #[test]
    fn toggling_names_never_restyles_counts_status_or_values() {
        let context = SelectionContext::Key {
            before: Some("before".into()),
            after: Some("after".into()),
        };
        let render = |selection| {
            selection_row(
                MultiSelectRow {
                    index: 1,
                    label: "user.name",
                    selection,
                    active: false,
                    section: false,
                },
                &context,
            )
            .into_iter()
            .map(|span| {
                span.style
                    .force_styling(true)
                    .apply_to(span.text)
                    .to_string()
            })
            .collect::<Vec<_>>()
        };
        let before = render(SelectionState::Unchecked);
        let after = render(SelectionState::Checked);
        assert_ne!(before[3], after[3]);
        assert_eq!(before[4..], after[4..]);
        assert!(after[4].contains("\u{1b}[2m"));
        assert_eq!(after[5..], [": ", "before", " → ", "after"]);
    }
}
