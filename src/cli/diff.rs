use std::path::{Path, PathBuf};

use anyhow::{Result, anyhow};
use clap::Args;
use dirs::home_dir;

use crate::actions::git::diff::View;
use crate::cli::CLI;
use crate::desired::DesiredTree;
use crate::diff::git::Report;
use crate::exec::Context;
use crate::overlays::{Overlay, Repository};
use crate::ui;

#[derive(Args, Debug)]
pub struct Params {
    #[arg(
        value_name = "OVERLAY_OR_PATH",
        help = "Diff overlays or matching source/target paths (defaults to active context, host_overlay, or all overlays)"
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
        help = "Diff every overlay, retaining configured host_overlay data"
    )]
    all: bool,

    #[arg(
        long,
        alias = "cached",
        conflicts_with = "all_changes",
        help = "Show staged changes instead of unstaged changes"
    )]
    staged: bool,

    #[arg(long, help = "Show both staged and unstaged changes")]
    all_changes: bool,

    #[arg(long, help = "Use Git's configured difftool")]
    difftool: bool,

    #[arg(long, help = "Use sudo to read protected targets")]
    sudo: bool,
}

pub async fn execute(cli: &CLI, args: &Params) -> Result<()> {
    if cli.debug {
        tracing::debug!(?cli, ?args, "CLI args");
    }

    let home = cli.resolve_home()?;
    let repo = Repository::new(home);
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
        (false, _) => names.iter().map(|name| repo.get(name)).collect(),
        (true, true) => repo.inspect_overlays()?,
        (true, false) => {
            let ctx = Context::builder()
                .read_only(true)
                .privileged_inspection(args.sudo)
                .root(root.clone())
                .repository(repo.clone())
                .build();
            match tokio::task::spawn_blocking(move || crate::selection::infer_or_host(&ctx))
                .await??
            {
                Some(overlay) => vec![Ok(overlay)],
                None => repo.inspect_overlays()?,
            }
        }
    };

    if overlays.is_empty() {
        paths.check()?;
        ui::info("No overlays found.");
        return Ok(());
    }

    let views = if args.all_changes {
        vec![View::Staged, View::Unstaged]
    } else if args.staged {
        vec![View::Staged]
    } else {
        vec![View::Unstaged]
    };
    let multiple = overlays.len() > 1;
    let path_only = !paths.is_empty() && names.is_empty();
    let mut comparisons = std::collections::BTreeMap::new();
    let mut owners = std::collections::BTreeSet::new();
    let mut failures = 0;
    for overlay in overlays {
        let overlay = match overlay {
            Ok(overlay) => overlay,
            Err(error) => {
                ui::warn(format!("{error:#}"));
                failures += 1;
                continue;
            }
        };
        let root = match super::common::overlay_root(args.root.as_deref(), &overlay, &root) {
            Ok(root) => root,
            Err(error) => {
                ui::warn(format!("Overlay {}: {error:#}", overlay.name));
                failures += 1;
                continue;
            }
        };
        let report = match build_overlay_diff(
            &repo,
            &root,
            &overlay,
            args.no_uses || (!paths.is_empty() && !names.contains(&overlay.name)),
            views.clone(),
            if paths.is_empty() {
                None
            } else {
                Some(paths.clone())
            },
            names.contains(&overlay.name),
            args.sudo,
        )
        .await
        {
            Ok(report) => report,
            Err(error) => {
                ui::warn(format!("Overlay {}: {error:#}", overlay.name));
                crate::target_fs::suggest_sudo(&error);
                failures += 1;
                continue;
            }
        };
        let _pause = ui::progress::pause()?;
        for diagnostic in &report.diagnostics {
            ui::warn(diagnostic);
        }
        for comparison in report.comparisons {
            if comparison.scope.is_empty() {
                continue;
            }
            owners.insert(overlay.name.clone());
            // Only comparisons sharing the same Git baseline can use one invocation.
            let key = (
                comparison.view != View::Staged,
                comparison.repository.clone(),
                comparison.view,
                comparison.trees,
                comparison.baseline.clone(),
            );
            comparisons
                .entry(key)
                .and_modify(
                    |(_, existing): &mut (String, crate::actions::git::diff::Comparison)| {
                        existing.scope.extend(comparison.scope.iter().cloned());
                        existing.scope.sort();
                        existing.scope.dedup();
                    },
                )
                .or_insert((overlay.name.clone(), comparison));
        }
    }

    // Keep progress hidden while Git, a pager, or a difftool owns the terminal.
    let _pause = ui::progress::pause()?;
    if multiple && !path_only && !comparisons.is_empty() {
        ui::warn(format!(
            "Diff — overlays {}",
            owners.into_iter().collect::<Vec<_>>().join(", ")
        ));
    }
    for (_, (overlay, comparison)) in comparisons {
        // A header above an empty diff is noise that buries real output.
        match comparison.has_changes().await {
            Ok(true) => {}
            Ok(false) => continue,
            Err(error) => {
                ui::warn(format!("Overlay {overlay}: {error:#}"));
                failures += 1;
                continue;
            }
        }
        if !multiple && !path_only {
            ui::warn(format!(
                "Overlay {} — repository {} — {}{}",
                crate::ui::style::overlay(&overlay).for_stderr(),
                crate::ui::style::repository(comparison.repository.display()).for_stderr(),
                if comparison.view == View::Staged {
                    "staged"
                } else {
                    "unstaged"
                },
                comparison
                    .baseline
                    .as_ref()
                    .map(|base| format!(" ({base})"))
                    .unwrap_or_default()
            ));
        }
        if let Err(error) = comparison.present(args.difftool).await {
            ui::warn(format!("Overlay {overlay}: {error:#}"));
            failures += 1;
        }
    }

    paths.check()?;
    if failures > 0 {
        return Err(anyhow!(
            "diff failed for {failures} overlay or comparison(s)"
        ));
    }
    Ok(())
}

// The values differ per overlay, so grouping them would only rename the list.
#[allow(clippy::too_many_arguments)]
async fn build_overlay_diff(
    repo: &Repository,
    root: &Path,
    overlay: &Overlay,
    no_uses: bool,
    views: Vec<View>,
    paths: Option<crate::reporting::Paths>,
    full: bool,
    sudo: bool,
) -> Result<Report> {
    let ctx = Context::builder()
        .read_only(true)
        .privileged_inspection(sudo)
        .root(root.to_path_buf())
        .repository(repo.clone())
        .overlay(overlay.clone())
        .no_uses(no_uses)
        .build();
    let ctx = ctx.resolve_data()?;
    let target = overlay.resolve_target(&ctx)?;
    let ctx = ctx.with_resolved_overlay(overlay.name.clone(), target.to_string_lossy().to_string());

    // Full `uses` graph (not `build_own`): diff reports on everything an
    // overlay pulls in, exactly like `status` and `Overlay::apply` do.
    let overlay = overlay.clone();
    tokio::task::spawn_blocking(move || {
        let desired = if paths.is_some() && !full {
            let built = DesiredTree::build_reporting_scoped(&ctx, &overlay, paths.as_ref())?;
            if let Some(paths) = &paths {
                for (index, error) in built.exclusions {
                    if paths.entry(&built.desired.entries()[index]) {
                        return Err(error);
                    }
                }
            }
            built.desired
        } else {
            DesiredTree::build(&ctx, &overlay)?
        };
        if let Some(paths) = paths {
            let scoped = Report::build_scoped(&desired, &views, Some(&paths))?;
            if !full {
                return Ok(scoped);
            }
        }
        Report::build(&desired, &views)
    })
    .await?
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
            staged: false,
            all_changes: false,
            difftool: false,
            sudo: false,
        }
    }

    #[tokio::test]
    async fn diff_empty_repository() {
        if crate::cli::common::run_in_isolated_process() {
            return;
        }
        let tmp = TempDir::new().unwrap();
        let cli = make_cli(tmp.path().to_path_buf());
        let result = execute(&cli, &params(None, tmp.path().to_path_buf())).await;
        assert!(result.is_ok());
    }

    #[tokio::test]
    async fn diff_missing_overlay_target_reports_missing() {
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
    async fn diff_named_overlay_only() {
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
    async fn diff_unknown_overlay_errors() {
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

    #[tokio::test]
    async fn diff_conflicting_file_shows_content_diff() {
        if crate::cli::common::run_in_isolated_process() {
            return;
        }
        let tmp = TempDir::new().unwrap();
        let root = tmp.child("root");
        root.create_dir_all().unwrap();
        let ov = tmp.path().join("conflicted");
        fs::create_dir_all(&ov).unwrap();
        fs::write(ov.join("over.toml"), "target = \"~\"").unwrap();
        fs::write(ov.join("file.txt"), "overlay content").unwrap();
        fs::write(root.path().join("file.txt"), "existing content").unwrap();

        let cli = make_cli(tmp.path().to_path_buf());
        let result = execute(&cli, &params(None, root.path().to_path_buf())).await;
        assert!(result.is_ok());
    }

    #[tokio::test]
    async fn diff_multiple_overlays() {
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
    async fn diff_host_overlay_narrows_omitted_name() {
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
    async fn diff_all_flag_overrides_configured_default() {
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
    async fn diff_misconfigured_host_overlay_errors() {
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
