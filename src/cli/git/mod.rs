use std::path::{Path, PathBuf};

use anyhow::{Result, anyhow};
use clap::Subcommand;

use crate::cli::CLI;
use crate::cli::crypt::FilterCommand;
use crate::overlays::{Overlay, Repository};

mod add;
mod config;
pub(crate) mod mount;
mod status;

#[derive(Subcommand, Debug)]
pub enum Commands {
    #[command(about = "Add files from the current git repository to an overlay")]
    Add(add::Params),
    #[command(
        subcommand,
        about = "Round-trip repository Git settings with an overlay"
    )]
    Config(config::Commands),
    // Existing local Git configs must keep working until unlock refreshes their commands.
    #[command(
        subcommand,
        hide = true,
        about = "Run the repository encryption filter"
    )]
    Filter(FilterCommand),
    #[command(hide = true, about = "Run the long-lived Git encryption filter")]
    FilterProcess,
    #[command(about = "Mount the current git repository to an overlay")]
    Mount(mount::Params),
    #[command(about = "Show overlay status for the current git repository")]
    Status(status::Params),
    #[command(hide = true, about = "Convert an encrypted Git file for diff display")]
    Textconv { file: PathBuf },
}

/// Dispatch a `over git <subcommand>` invocation.
pub async fn execute(cli: &CLI, cmd: &Commands) -> Result<()> {
    match cmd {
        Commands::Filter(FilterCommand::Clean { path }) => {
            crate::crypt::filter::once_path(true, path.as_deref())
        }
        Commands::Filter(FilterCommand::Smudge { path }) => {
            crate::crypt::filter::once_path(false, path.as_deref())
        }
        Commands::FilterProcess => crate::crypt::filter::process(),
        Commands::Textconv { file } => crate::crypt::textconv::run(file),
        Commands::Mount(opt) => mount::execute(cli, opt).await,
        Commands::Add(opt) => add::execute(cli, opt).await,
        Commands::Status(opt) => status::execute(cli, opt).await,
        Commands::Config(command) => config::execute(cli, command).await,
    }
}

// ── Shared helpers ───────────────────────────────────────────────────────

/// Discover the git repository from the current working directory.
pub fn discover_repo() -> Result<git2::Repository> {
    git2::Repository::discover(".").map_err(|e| anyhow!("not a git repository: {}", e))
}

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

/// Read `over.overlay` from the repository's local git config.
pub fn get_overlay_config(repo: &git2::Repository) -> Result<Option<String>> {
    crate::actions::git::association::read(repo)
}

/// Write `over.overlay` to the repository's local git config.
pub fn set_overlay_config(repo: &git2::Repository, name: &str) -> Result<()> {
    crate::document_edit::git::write(
        &repo.commondir().join("config"),
        std::collections::BTreeMap::from([("over.overlay".into(), Some(name.to_owned().into()))]),
    )
}

/// How a `git` subcommand may inspect targets while finding and validating its overlay.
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

/// Select without publishing an association so previews and failed validation stay read-only.
pub fn select_overlay(
    over_repo: &Repository,
    git_repo: &git2::Repository,
    overlay_name: Option<&str>,
    inspection: Inspection,
) -> Result<Overlay> {
    let ctx = crate::exec::Context::builder()
        .privileged_inspection(inspection.sudo)
        .dry_run(inspection.dry_run)
        .repository(over_repo.clone())
        .root(dirs::home_dir().ok_or_else(|| anyhow!("could not determine home directory"))?)
        .build();
    let path = match git_repo.workdir() {
        Some(path) => path.to_path_buf(),
        // Bare workspaces own their siblings, not the Git administration directory's children.
        None => main_repo_root(git_repo)?,
    };
    crate::cli::selection::select(&ctx, overlay_name, &[path])
}

#[cfg(test)]
mod tests {
    use super::*;
    use assert_fs::TempDir;
    use assert_fs::prelude::*;
    use std::fs;

    #[test]
    fn selecting_an_unassociated_overlay_does_not_publish_configuration() {
        let td = TempDir::new().unwrap();
        let (_gtd, git_repo) = temp_git_repo();
        td.child("ov/over.toml")
            .write_str(&format!(
                "target = '{}'",
                git_repo.workdir().unwrap().display()
            ))
            .unwrap();
        let over_repo = Repository::new(td.path().to_path_buf());
        let before = fs::read(git_repo.path().join("config")).unwrap();
        let overlay = select_overlay(&over_repo, &git_repo, None, Default::default()).unwrap();
        assert_eq!(overlay.name, "ov");
        assert_eq!(fs::read(git_repo.path().join("config")).unwrap(), before);
        assert_eq!(get_overlay_config(&git_repo).unwrap(), None);
    }

    #[test]
    fn an_unassociated_bare_workspace_uses_its_managed_siblings_for_inference() {
        let temp = TempDir::new().unwrap();
        let workspace = temp.path().join("workspace");
        let git_repo = git2::Repository::init_bare(workspace.join(".git")).unwrap();
        for name in ["one", "two"] {
            temp.child(format!("over/{name}/over.toml"))
                .write_str(&format!("target = '{}'", workspace.display()))
                .unwrap();
        }
        temp.child("over/one/file").write_str("managed").unwrap();
        let over_repo = Repository::new(temp.path().join("over"));
        assert_eq!(
            select_overlay(&over_repo, &git_repo, None, Default::default())
                .unwrap()
                .name,
            "one"
        );
        assert_eq!(get_overlay_config(&git_repo).unwrap(), None);
    }

    /// Helper: create a temp dir and init a bare-style git repo (non-bare, with workdir).
    fn temp_git_repo() -> (TempDir, git2::Repository) {
        let td = TempDir::new().unwrap();
        let repo = git2::Repository::init(td.path()).unwrap();
        (td, repo)
    }

    #[test]
    fn main_repo_root_resolves_workdir_for_regular_repo() {
        let (td, repo) = temp_git_repo();
        let root = main_repo_root(&repo).unwrap();
        // Canonicalize both sides: on Windows, libgit2's `workdir()` returns
        // a forward-slash path without the `\\?\` verbatim prefix, while
        // `Path::canonicalize()` adds that prefix, so comparing a raw
        // `root` against a canonicalized expectation would never match even
        // though both name the same directory.
        assert_eq!(
            root.canonicalize().unwrap(),
            td.path().canonicalize().unwrap()
        );
    }

    #[test]
    fn main_repo_root_resolves_parent_of_git_dir_for_bare_repo() {
        let td = TempDir::new().unwrap();
        let bare_path = td.path().join(".git");
        let repo = git2::Repository::init_bare(&bare_path).unwrap();
        let root = main_repo_root(&repo).unwrap();
        assert_eq!(
            root.canonicalize().unwrap(),
            td.path().canonicalize().unwrap()
        );
    }

    #[test]
    fn missing_overlay_config_returns_none() {
        let (_td, repo) = temp_git_repo();
        let cfg = get_overlay_config(&repo).unwrap();
        assert_eq!(cfg, None);
    }

    #[test]
    fn set_overlay_config_is_read_back_by_get() {
        let (_td, repo) = temp_git_repo();
        set_overlay_config(&repo, "myoverlay").unwrap();
        let cfg = get_overlay_config(&repo).unwrap();
        assert_eq!(cfg, Some("myoverlay".into()));
    }

    #[test]
    fn setting_overlay_config_twice_overwrites_previous_value() {
        let (_td, repo) = temp_git_repo();
        set_overlay_config(&repo, "first").unwrap();
        set_overlay_config(&repo, "second").unwrap();
        let cfg = get_overlay_config(&repo).unwrap();
        assert_eq!(cfg, Some("second".into()));
    }

    #[test]
    fn repo_under_overlay_target_returns_relative_subpath() {
        let td = TempDir::new().unwrap();
        // Create a minimal overlay with target = td path
        let overlay_dir = td.child("overlay");
        overlay_dir.create_dir_all().unwrap();
        // Escape backslashes so Windows paths don't get misparsed as TOML
        // unicode escape sequences.
        let target_str = td.path().to_string_lossy().replace('\\', "\\\\");
        overlay_dir
            .child("over.toml")
            .write_str(&format!("target = \"{}\"", target_str))
            .unwrap();

        let over_repo = Repository::new(td.path().to_path_buf());
        let overlay = over_repo.get("overlay").unwrap();

        let repo_dir = td.path().join("projects").join("myapp");
        fs::create_dir_all(&repo_dir).unwrap();

        let rel = repo_relative_path(
            &over_repo,
            &overlay,
            td.path(),
            &repo_dir,
            Default::default(),
        )
        .unwrap();
        assert_eq!(rel, PathBuf::from("projects/myapp"));
    }

    #[test]
    fn repo_not_under_overlay_target_errors() {
        let td = TempDir::new().unwrap();
        let overlay_dir = td.child("overlay");
        overlay_dir.create_dir_all().unwrap();
        let target_str = td
            .path()
            .join("subdir")
            .to_string_lossy()
            .replace('\\', "\\\\");
        overlay_dir
            .child("over.toml")
            .write_str(&format!("target = \"{}\"", target_str))
            .unwrap();

        let over_repo = Repository::new(td.path().to_path_buf());
        let overlay = over_repo.get("overlay").unwrap();

        let repo_dir = PathBuf::from("elsewhere");
        let result = repo_relative_path(
            &over_repo,
            &overlay,
            td.path(),
            &repo_dir,
            Default::default(),
        );
        assert!(result.is_err());
    }

    #[test]
    fn an_explicit_overlay_name_skips_git_config_selection() {
        let td = TempDir::new().unwrap();
        let overlay_dir = td.child("myoverlay");
        overlay_dir.create_dir_all().unwrap();
        overlay_dir
            .child("over.toml")
            .write_str("target = \"~\"")
            .unwrap();

        let over_repo = Repository::new(td.path().to_path_buf());
        let (_gtd, git_repo) = temp_git_repo();

        let overlay =
            select_overlay(&over_repo, &git_repo, Some("myoverlay"), Default::default()).unwrap();
        assert_eq!(overlay.name, "myoverlay");
    }

    #[test]
    fn an_omitted_overlay_name_uses_git_config_selection() {
        let td = TempDir::new().unwrap();
        let overlay_dir = td.child("dev");
        overlay_dir.create_dir_all().unwrap();
        overlay_dir
            .child("over.toml")
            .write_str("target = \"~\"")
            .unwrap();

        let over_repo = Repository::new(td.path().to_path_buf());
        let (_gtd, git_repo) = temp_git_repo();
        set_overlay_config(&git_repo, "dev").unwrap();

        let overlay = select_overlay(&over_repo, &git_repo, None, Default::default()).unwrap();
        assert_eq!(overlay.name, "dev");
    }
}
