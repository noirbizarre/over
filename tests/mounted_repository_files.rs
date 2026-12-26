//! Files the overlay owns inside a repository it mounts, such as a project's
//! `.config/mise.toml` that the project itself does not track.

mod common;

use std::fs;
use std::path::{Path, PathBuf};

use assert_cmd::Command;
use predicates::prelude::*;
use predicates::str::contains;
use tempfile::TempDir;

struct Fixture {
    temp: TempDir,
    source: PathBuf,
    root: PathBuf,
    repo: git2::Repository,
}

fn commit_all(repo: &git2::Repository, parents: &[&git2::Commit<'_>]) {
    let mut index = repo.index().unwrap();
    index
        .add_all(["*"], git2::IndexAddOption::DEFAULT, None)
        .unwrap();
    index.write().unwrap();
    let tree = repo.find_tree(index.write_tree().unwrap()).unwrap();
    let signature = git2::Signature::now("Test", "test@example.com").unwrap();
    repo.commit(
        Some("HEAD"),
        &signature,
        &signature,
        "fixture",
        &tree,
        parents,
    )
    .unwrap();
}

/// A listed file as the platform writes it, since labels use the native separator.
fn native(parts: &[&str]) -> String {
    parts.iter().collect::<PathBuf>().display().to_string()
}

impl Fixture {
    /// An overlay in `checkout` mode that mounts `project`, a repository with its own files.
    fn new(worktrees: bool) -> Self {
        let temp = TempDir::new().unwrap();
        let source = temp.path().join("source");
        let root = temp.path().join("home");
        let upstream = temp.path().join("upstream");
        let upstream_repo = git2::Repository::init(&upstream).unwrap();
        upstream_repo.set_head("refs/heads/main").unwrap();
        fs::write(upstream.join("repository.txt"), "original\n").unwrap();
        commit_all(&upstream_repo, &[]);
        fs::create_dir_all(source.join("ws")).unwrap();
        fs::write(
            source.join("ws/over.yaml"),
            format!(
                "target: '~'\nmode: checkout\ngit:\n  project:\n    url: '{}'\n    worktree: {worktrees}\n",
                upstream.display()
            ),
        )
        .unwrap();
        fs::write(source.join("ws/top.txt"), "top\n").unwrap();
        let repo = git2::Repository::init(&source).unwrap();
        common::integrate_on_commit(&source);
        commit_all(&repo, &[]);
        let fixture = Self {
            temp,
            source,
            root,
            repo,
        };
        fixture
            .command("apply")
            .args(["ws", "--no-prompt"])
            .assert()
            .success();
        fixture
    }

    fn command(&self, verb: &str) -> Command {
        let mut command = Command::cargo_bin("over").unwrap();
        command
            .env("NO_COLOR", "1")
            .env("XDG_STATE_HOME", self.temp.path().join("state"))
            .arg("--home")
            .arg(&self.source)
            .arg(verb);
        // `commit` reads the target root from the recorded checkout and accepts no flag for it.
        if verb != "commit" {
            command.arg("--target").arg(&self.root);
        }
        command
    }

    /// The overlay's own file inside the mounted repository, which the repository does not track.
    fn local_file(&self) -> PathBuf {
        self.root.join("project/.config/mise.toml")
    }

    fn source_index_lists(&self, path: &str) -> bool {
        common::staged_index(&git2::Repository::open(&self.source).unwrap())
            .get_path(Path::new(path), 0)
            .is_some()
    }

    fn commit_head(&self) -> git2::Oid {
        self.repo.head().unwrap().peel_to_commit().unwrap().id()
    }
}

#[rstest::rstest]
#[case::clone(false)]
#[case::bare_repository_workspace(true)]
fn a_file_inside_a_mounted_repository_can_be_added_committed_and_synchronized(
    #[case] worktrees: bool,
) {
    let fixture = Fixture::new(worktrees);
    let file = fixture.local_file();
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(&file, "[tools]\nnode = \"22\"\n").unwrap();

    // Staging records the file in the overlay's source repository.
    fixture
        .command("add")
        .args(["--overlay", "ws"])
        .arg(&file)
        .assert()
        .success();
    assert!(fixture.source_index_lists("ws/project/.config/mise.toml"));

    // Committing publishes it, and the checkout then reports nothing to do.
    let before = fixture.commit_head();
    fixture
        .command("commit")
        .args(["ws", "--no-prompt", "--message", "add mise"])
        .assert()
        .success();
    assert_ne!(fixture.commit_head(), before);
    fixture
        .command("status")
        .args(["ws", "--short"])
        .assert()
        .success()
        .stdout("");

    // A later edit is an unstaged change to that file, and the repository's files are not read.
    fs::write(&file, "[tools]\nnode = \"24\"\n").unwrap();
    fixture
        .command("status")
        .arg("ws")
        .assert()
        .success()
        // The path is printed with mixed separators on Windows, so match its tail.
        .stdout(contains("mise.toml (unstaged)"))
        .stdout(contains("repository.txt").not());

    // Synchronizing refuses to run over an uncommitted edit and leaves the file alone.
    fixture
        .command("sync")
        .args(["ws", "--no-prompt"])
        .assert()
        .failure()
        .stdout(contains("uncommitted changes"));
    assert_eq!(
        fs::read_to_string(&file).unwrap(),
        "[tools]\nnode = \"24\"\n"
    );

    // Once the edit is committed, synchronizing succeeds and keeps the file.
    fixture
        .command("add")
        .args(["--overlay", "ws"])
        .arg(&file)
        .assert()
        .success();
    fixture
        .command("commit")
        .args(["ws", "--no-prompt", "--message", "update mise"])
        .assert()
        .success();
    fixture
        .command("sync")
        .args(["ws", "--no-prompt"])
        .assert()
        .success();
    assert_eq!(
        fs::read_to_string(&file).unwrap(),
        "[tools]\nnode = \"24\"\n"
    );
}

/// Answers to the questions `over add` asks, in order, with every question recorded.
struct Script {
    answers: std::collections::VecDeque<Vec<usize>>,
    asked: Vec<(String, Vec<String>, Vec<usize>)>,
}

impl Script {
    fn new(answers: impl IntoIterator<Item = Vec<usize>>) -> Self {
        Self {
            answers: answers.into_iter().collect(),
            asked: Vec::new(),
        }
    }
}

impl over::cli::add::Choose for Script {
    fn choose(
        &mut self,
        prompt: &str,
        labels: &[String],
        defaults: &[usize],
    ) -> anyhow::Result<Vec<usize>> {
        self.asked
            .push((prompt.to_owned(), labels.to_vec(), defaults.to_vec()));
        self.answers
            .pop_front()
            .ok_or_else(|| anyhow::anyhow!("unexpected question: {prompt}"))
    }
}

impl Fixture {
    /// A second repository the overlay does not declare, holding a tracked and an untracked file.
    fn undeclared_repository(&self) -> PathBuf {
        let path = self.root.join("other");
        let repo = git2::Repository::init(&path).unwrap();
        repo.remote("origin", "https://example.com/other.git")
            .unwrap();
        fs::write(path.join("README"), "tracked\n").unwrap();
        commit_all(&repo, &[]);
        fs::write(path.join("local.env"), "SECRET=1\n").unwrap();
        path
    }

    /// Untracked files inside the mounted `project`, one of them hidden by the repository itself.
    fn project_files(&self) {
        let project = self.root.join("project");
        fs::create_dir_all(project.join(".config")).unwrap();
        fs::write(project.join(".config/mise.toml"), "[tools]\n").unwrap();
        fs::write(project.join("scratch.txt"), "scratch\n").unwrap();
        fs::create_dir_all(project.join(".venv")).unwrap();
        fs::write(project.join(".venv/lib.py"), "ignored\n").unwrap();
        let exclude = project.join(".git/info/exclude");
        fs::create_dir_all(exclude.parent().unwrap()).unwrap();
        fs::write(exclude, ".venv/\n").unwrap();
        fs::write(self.root.join("new.txt"), "new\n").unwrap();
    }

    /// Run `over add` in-process with scripted answers, as a user in a terminal would.
    async fn add(
        &self,
        selections: Vec<PathBuf>,
        script: Option<&mut Script>,
    ) -> anyhow::Result<()> {
        // The checkout state lives in the XDG state directory the fixture's `apply` used.
        // SAFETY: nextest runs every test in its own process, and nothing else is running.
        unsafe { std::env::set_var("XDG_STATE_HOME", self.temp.path().join("state")) };
        let repository = over::overlays::Repository::new(self.source.clone());
        let overlay = repository.get("ws")?;
        let ctx = over::exec::Context::builder()
            .root(self.root.clone())
            .repository(repository)
            // Naming the overlay authorizes it to acquire paths in a shared checkout.
            .acquire_checkout_paths(true)
            .build()
            .with_overlay(overlay.clone())
            .resolve_data()?;
        let chooser = script.map(|script| script as &mut dyn over::cli::add::Choose);
        over::cli::add::add_selection(&ctx, &overlay, selections, chooser, false)
            .await
            .map(drop)
    }

    fn descriptor(&self) -> String {
        fs::read_to_string(self.source.join("ws/over.yaml")).unwrap()
    }
}

#[tokio::test]
async fn tracking_every_nested_repository_mounts_it_and_adds_only_the_files_picked() {
    let fixture = Fixture::new(false);
    fixture.undeclared_repository();
    fixture.project_files();
    // Repositories are listed by path: `other` then `project`. Pick both, then one file each.
    let mut script = Script::new([vec![0, 1], vec![0], vec![0]]);
    fixture
        .add(vec![fixture.root.clone()], Some(&mut script))
        .await
        .unwrap();

    // The declared repository is pre-checked; the new one is not.
    assert_eq!(script.asked[0].2, vec![1]);
    // The repository's own ignored files are never offered, nor its tracked ones.
    let offered: Vec<_> = script.asked[1..].iter().flat_map(|q| q.1.clone()).collect();
    assert!(offered.contains(&"local.env".to_owned()), "{offered:?}");
    assert!(
        offered.contains(&native(&[".config", "mise.toml"])),
        "{offered:?}"
    );
    assert!(offered.contains(&"scratch.txt".to_owned()), "{offered:?}");
    assert!(
        !offered.iter().any(|label| label.contains(".venv")),
        "{offered:?}"
    );
    assert!(!offered.contains(&"README".to_owned()), "{offered:?}");
    // Nothing is pre-selected among the files.
    assert!(
        script.asked[1..]
            .iter()
            .all(|question| question.2.is_empty())
    );

    // `other` is now mounted, and exactly the picked files plus the plain file are staged.
    assert!(
        fixture.descriptor().contains("other:"),
        "{}",
        fixture.descriptor()
    );
    assert!(fixture.source_index_lists("ws/other/local.env"));
    assert!(fixture.source_index_lists("ws/project/.config/mise.toml"));
    assert!(fixture.source_index_lists("ws/new.txt"));
    assert!(!fixture.source_index_lists("ws/project/scratch.txt"));
    // The repository hides what the overlay owns from its own `git status`.
    let mut options = git2::StatusOptions::new();
    options
        .include_untracked(true)
        .recurse_untracked_dirs(true)
        .include_ignored(false);
    let project = git2::Repository::open(fixture.root.join("project")).unwrap();
    let status = project
        .statuses(Some(&mut options))
        .unwrap()
        .iter()
        .filter_map(|entry| entry.path().ok().map(str::to_owned))
        .collect::<Vec<_>>();
    assert!(
        !status.contains(&".config/mise.toml".to_owned()),
        "{status:?}"
    );
    // `scratch.txt` was not picked, so the repository still lists it.
    assert!(status.contains(&"scratch.txt".to_owned()), "{status:?}");
}

#[tokio::test]
async fn an_unselected_nested_repository_and_its_files_are_skipped_and_not_mounted() {
    let fixture = Fixture::new(false);
    fixture.undeclared_repository();
    fixture.project_files();
    // Keep only `project`; the answer for its files picks nothing.
    let mut script = Script::new([vec![1], vec![]]);
    fixture
        .add(vec![fixture.root.clone()], Some(&mut script))
        .await
        .unwrap();

    assert!(!fixture.descriptor().contains("other:"));
    assert!(!fixture.source_index_lists("ws/other/local.env"));
    assert!(!fixture.source_index_lists("ws/project/.config/mise.toml"));
    // Files outside any nested repository are still added.
    assert!(fixture.source_index_lists("ws/new.txt"));
}

#[tokio::test]
async fn naming_a_file_in_an_untracked_repository_offers_to_mount_it_and_adds_the_file() {
    let fixture = Fixture::new(false);
    let other = fixture.undeclared_repository();
    // The named file is explicit, so its repository is pre-checked and no file list follows.
    let mut script = Script::new([vec![0]]);
    fixture
        .add(vec![other.join("local.env")], Some(&mut script))
        .await
        .unwrap();

    assert_eq!(script.asked.len(), 1);
    assert_eq!(script.asked[0].2, vec![0]);
    assert!(fixture.descriptor().contains("other:"));
    assert!(fixture.source_index_lists("ws/other/local.env"));
}

#[tokio::test]
async fn without_a_terminal_nothing_is_asked_and_undeclared_repositories_are_left_alone() {
    let fixture = Fixture::new(false);
    fixture.undeclared_repository();
    fixture.project_files();
    fixture.add(vec![fixture.root.clone()], None).await.unwrap();

    assert!(!fixture.descriptor().contains("other:"));
    assert!(!fixture.source_index_lists("ws/other/local.env"));
    assert!(!fixture.source_index_lists("ws/project/.config/mise.toml"));
    assert!(fixture.source_index_lists("ws/new.txt"));
}

#[tokio::test]
async fn a_bare_repository_workspace_offers_the_files_beside_its_worktrees() {
    let fixture = Fixture::new(true);
    let container = fixture.root.join("project");
    // The container holds the bare repository and its worktrees; files beside them are the
    // overlay's, such as a `.config/mise.toml` shared by every worktree.
    fs::create_dir_all(container.join(".config")).unwrap();
    fs::write(container.join(".config/mise.toml"), "[tools]\n").unwrap();
    fs::write(container.join("notes.md"), "notes\n").unwrap();
    // A worktree's own files are its repository's, never offered.
    assert!(container.join("main").is_dir());
    fs::write(container.join("main/untracked-in-worktree.txt"), "x\n").unwrap();

    let mut script = Script::new([vec![0], vec![0, 1]]);
    fixture
        .add(vec![fixture.root.clone()], Some(&mut script))
        .await
        .unwrap();

    // The declared workspace is pre-checked, so it is already tracked and needs no mounting.
    assert_eq!(script.asked[0].2, vec![0]);
    let offered = &script.asked[1].1;
    assert!(
        offered.contains(&native(&[".config", "mise.toml"])),
        "{offered:?}"
    );
    assert!(offered.contains(&"notes.md".to_owned()), "{offered:?}");
    assert!(
        !offered
            .iter()
            .any(|label| label.contains("untracked-in-worktree")),
        "{offered:?}"
    );
    assert!(fixture.source_index_lists("ws/project/.config/mise.toml"));
    assert!(fixture.source_index_lists("ws/project/notes.md"));
}

#[test]
fn git_add_reports_the_nested_repositories_it_skips() {
    let fixture = Fixture::new(false);
    let other = fixture.undeclared_repository();

    Command::cargo_bin("over")
        .unwrap()
        .env("XDG_STATE_HOME", fixture.temp.path().join("state"))
        .current_dir(&other)
        .arg("--home")
        .arg(&fixture.source)
        .args(["git", "add", "--overlay", "ws", "--target"])
        .arg(&fixture.root)
        .arg(&fixture.root)
        .assert()
        .success()
        .stderr(contains("skipped nested repository"));
}
