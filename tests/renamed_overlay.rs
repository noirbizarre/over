//! A checkout keeps working after its overlay is renamed in the source repository.

use std::fs;
use std::path::PathBuf;

use assert_cmd::Command;
use predicates::prelude::PredicateBooleanExt as _;
use predicates::str::contains;
use tempfile::TempDir;

struct Fixture {
    temp: TempDir,
    source: PathBuf,
    root: PathBuf,
    repo: git2::Repository,
}

impl Fixture {
    /// Overlay `before` checked out into the target, with two source files.
    fn new() -> Self {
        let temp = TempDir::new().unwrap();
        let source = temp.path().join("source");
        let root = temp.path().join("home");
        fs::create_dir_all(source.join("before")).unwrap();
        fs::write(
            source.join("before/over.yaml"),
            "target: '~'\nmode: checkout\n",
        )
        .unwrap();
        fs::write(source.join("before/one.txt"), "one\n").unwrap();
        fs::write(source.join("before/two.txt"), "two\n").unwrap();
        let repo = git2::Repository::init(&source).unwrap();
        let fixture = Self {
            temp,
            source,
            root,
            repo,
        };
        fixture.commit("add overlay");
        fixture
            .command("apply")
            .args(["before", "--no-prompt"])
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
            .arg(verb)
            .arg("--target")
            .arg(&self.root);
        command
    }

    fn commit(&self, message: &str) {
        let mut index = self.repo.index().unwrap();
        index
            .add_all(["*"], git2::IndexAddOption::DEFAULT, None)
            .unwrap();
        // Paths removed by the rename must leave the index as well.
        index.update_all(["*"], None).unwrap();
        index.write().unwrap();
        let tree = self.repo.find_tree(index.write_tree().unwrap()).unwrap();
        let parents: Vec<_> = self
            .repo
            .head()
            .ok()
            .and_then(|head| head.peel_to_commit().ok())
            .into_iter()
            .collect();
        let signature = git2::Signature::now("Test", "test@example.com").unwrap();
        self.repo
            .commit(
                Some("HEAD"),
                &signature,
                &signature,
                message,
                &tree,
                &parents.iter().collect::<Vec<_>>(),
            )
            .unwrap();
    }

    /// Rename `before` to `after` in the source repository, as `git mv` and a commit would.
    fn rename_overlay(&self) {
        fs::rename(self.source.join("before"), self.source.join("after")).unwrap();
        self.commit("rename overlay");
    }
}

#[test]
fn sync_follows_an_overlay_renamed_in_the_source_and_prints_what_it_did() {
    let fixture = Fixture::new();
    fixture.rename_overlay();

    fixture
        .command("sync")
        .args(["after", "--no-prompt"])
        .assert()
        .success()
        .stdout(contains("overlay before was renamed to after"));

    // The checkout is now associated with the new name, so a second run has nothing to follow.
    fixture
        .command("sync")
        .args(["after", "--no-prompt"])
        .assert()
        .success()
        .stdout(contains("was renamed").not());
}

#[test]
fn source_changes_made_in_the_renaming_commit_reach_the_checkout() {
    let fixture = Fixture::new();
    fs::rename(fixture.source.join("before"), fixture.source.join("after")).unwrap();
    fs::write(fixture.source.join("after/three.txt"), "three\n").unwrap();
    fixture.commit("rename overlay and add a file");

    fixture
        .command("sync")
        .args(["after", "--no-prompt"])
        .assert()
        .success();

    // Following the rename keeps the old base, so the new file counts as a source change to pull.
    assert_eq!(
        fs::read_to_string(fixture.root.join("three.txt")).unwrap(),
        "three\n"
    );
}

#[test]
fn a_local_edit_is_kept_and_reported_as_usual_when_the_overlay_is_renamed() {
    let fixture = Fixture::new();
    fs::write(fixture.root.join("one.txt"), "edited\n").unwrap();
    fixture.rename_overlay();

    // The rename is followed, and the edit blocks the sync exactly as it did before the rename.
    fixture
        .command("sync")
        .args(["after", "--no-prompt"])
        .assert()
        .failure()
        .stdout(contains("overlay before was renamed to after"))
        .stdout(contains("uncommitted changes"));

    assert_eq!(
        fs::read_to_string(fixture.root.join("one.txt")).unwrap(),
        "edited\n"
    );
}

#[test]
fn a_dry_run_reports_the_rename_without_changing_the_state() {
    let fixture = Fixture::new();
    fixture.rename_overlay();

    // A second dry run still has the rename to report, so the first wrote nothing.
    for _ in 0..2 {
        fixture
            .command("apply")
            .args(["after", "--dry-run", "--no-prompt"])
            .assert()
            .stdout(contains("would follow"));
    }
}
