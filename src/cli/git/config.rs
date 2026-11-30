use std::collections::BTreeSet;
use std::io::IsTerminal;
use std::path::PathBuf;

use anyhow::{Context, Result, ensure};
use choisir::SearchMode;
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
    /// Set a value in both the overlay and the live repository.
    Set(Set),
    /// Remove managed settings from the overlay and the live repository.
    Rm(Remove),
}

#[derive(Args, Clone, Debug)]
pub struct Target {
    #[arg(short, long, help = "Select the target overlay")]
    overlay: Option<String>,
    #[arg(long, help = "Target the current worktree's private configuration")]
    worktree: bool,
    #[arg(long, help = "Exclude a Git key glob (repeatable)")]
    exclude: Vec<String>,
    #[arg(long, help = "Include settings excluded by persistent ignore rules")]
    no_ignore: bool,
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
    patterns: Vec<String>,
}

#[derive(Args, Clone, Debug)]
pub struct Set {
    #[command(flatten)]
    target: Target,
    key: String,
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
    let overlay = super::select_overlay(&over, &repo, target.overlay.as_deref())?;
    let root = dirs::home_dir().context("cannot determine home directory")?;
    let logical =
        super::repo_relative_path(&over, &overlay, &root, &super::main_repo_root(&repo)?)?;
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
            print!("{}", snapshot.diff(&keys));
        }
        Commands::Set(args) => {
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
                ui::info(format!(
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
    let groups = selection_groups(&snapshot.desired, &snapshot.live, keys);
    let prompts = Prompts::default();
    let choices = prompts
        .multi_select()
        .search(SearchMode::Typeahead)
        .with_prompt("Select sections or individual Git settings")
        .items(
            groups
                .iter()
                .enumerate()
                .map(|(index, (label, _))| (index, label.as_str())),
        )
        .interact()
        .context("configuration selection cancelled")?;
    Ok(selected_groups(&groups, choices))
}

fn selected_groups(groups: &[(String, BTreeSet<String>)], choices: Vec<usize>) -> BTreeSet<String> {
    choices
        .into_iter()
        .flat_map(|index| groups[index].1.clone())
        .collect()
}

fn selection_groups(
    desired: &Settings,
    live: &Settings,
    keys: &BTreeSet<String>,
) -> Vec<(String, BTreeSet<String>)> {
    let mut sections: std::collections::BTreeMap<&str, BTreeSet<String>> =
        std::collections::BTreeMap::new();
    for key in keys {
        sections
            .entry(key.rsplit_once('.').map_or(key, |(section, _)| section))
            .or_default()
            .insert(key.clone());
    }
    let mut groups = Vec::new();
    for (section, keys) in sections {
        groups.push((
            format!("[{}] — all {} keys", escaped(section), keys.len()),
            keys.clone(),
        ));
        for key in keys {
            let before = desired
                .get(&key)
                .map(ToString::to_string)
                .unwrap_or_else(|| "(unmanaged)".into());
            let after = live
                .get(&key)
                .map(ToString::to_string)
                .unwrap_or_else(|| "(missing)".into());
            groups.push((
                format!(
                    "  {}: {} → {}",
                    escaped(&key),
                    escaped(&before),
                    escaped(&after)
                ),
                BTreeSet::from([key]),
            ));
        }
    }
    groups
}

fn finish(snapshot: &Snapshot, edits: Edits, live: bool, dry_run: bool) -> Result<()> {
    let plan = snapshot.plan(&edits, live)?;
    for file in &plan.files {
        ui::info(format!(
            "{} {}",
            if dry_run { "Would update" } else { "Update" },
            file.path.display()
        ))?;
    }
    if dry_run {
        for (key, value) in &edits {
            println!(
                "{} {}{}",
                if value.is_some() { "set" } else { "remove" },
                escaped(key),
                value
                    .as_ref()
                    .map(|value| format!(" = {}", escaped(&value.to_string())))
                    .unwrap_or_default()
            );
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
    fn multiselect_accepts_sections_or_individual_keys_and_cancels_without_a_selection() {
        let live = Settings::from([
            ("user.email".into(), "mail".into()),
            ("user.name".into(), "name".into()),
        ]);
        let keys = live.keys().cloned().collect();
        let groups = selection_groups(&Settings::new(), &live, &keys);
        let prompts = Prompts::default();
        let mut accept = ScriptSession::new([Key::Char(' '), Key::Enter]);
        let choices = prompts
            .multi_select()
            .search(SearchMode::Typeahead)
            .items(
                groups
                    .iter()
                    .enumerate()
                    .map(|(index, (label, _))| (index, label.as_str())),
            )
            .interact_with_session(&mut accept)
            .unwrap();
        assert_eq!(selected_groups(&groups, choices), keys);
        assert_eq!(selected_groups(&groups, vec![0, 1]), keys);
        assert_eq!(
            selected_groups(&groups, vec![1]),
            BTreeSet::from(["user.email".into()])
        );
        let mut cancel = ScriptSession::new([Key::Char(' '), Key::Escape]);
        assert!(
            prompts
                .multi_select()
                .search(SearchMode::Typeahead)
                .items(
                    groups
                        .iter()
                        .enumerate()
                        .map(|(index, (label, _))| (index, label.as_str()))
                )
                .interact_with_session(&mut cancel)
                .is_err()
        );
    }
}
