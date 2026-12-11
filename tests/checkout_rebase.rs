//! A virtual checkout whose recorded base commit was removed from the source
//! repository: how `apply` and `doctor --fix` report and repair it.
#![cfg(unix)]

use std::fs;
use std::path::PathBuf;

use assert_cmd::Command;
use predicates::prelude::PredicateBooleanExt;
use predicates::str::contains;
use tempfile::TempDir;

/// A commit that no repository contains.
const GONE: &str = "1111111111111111111111111111111111111111";

struct Fixture {
    temp: TempDir,
    source: PathBuf,
    home: PathBuf,
}

impl Fixture {
    /// A checkout that was applied and whose recorded base was then removed.
    fn with_missing_base() -> Self {
        let temp = TempDir::new().unwrap();
        let source = temp.path().join("source");
        let home = temp.path().join("home");
        fs::create_dir_all(source.join("ov")).unwrap();
        fs::write(source.join("ov/file"), "original").unwrap();
        fs::write(
            source.join("ov/over.yaml"),
            "target: ~/checkout\nmode: checkout\n",
        )
        .unwrap();
        let repo = git2::Repository::init(&source).unwrap();
        repo.config().unwrap().set_str("user.name", "Test").unwrap();
        repo.config()
            .unwrap()
            .set_str("user.email", "test@example.com")
            .unwrap();
        let mut index = repo.index().unwrap();
        index
            .add_all(["*"], git2::IndexAddOption::DEFAULT, None)
            .unwrap();
        index.write().unwrap();
        let tree = repo.find_tree(index.write_tree().unwrap()).unwrap();
        let signature = repo.signature().unwrap();
        repo.commit(Some("HEAD"), &signature, &signature, "fixture", &tree, &[])
            .unwrap();
        let fixture = Self { temp, source, home };
        fixture
            .command("apply")
            .args(["ov", "--no-prompt", "--target"])
            .arg(&fixture.home)
            .assert()
            .success();
        let recorded = fixture.recorded_base();
        let state = fixture.state_file();
        let content = fs::read_to_string(&state).unwrap();
        // Rewriting history makes the recorded commit unreachable; replacing the
        // hash is the same observable state without depending on `git gc` timing.
        fs::write(&state, content.replace(&recorded, GONE)).unwrap();
        fixture
    }

    fn state_file(&self) -> PathBuf {
        self.temp.path().join("state/over/virtual_checkout.toml")
    }

    fn recorded_base(&self) -> String {
        let content = fs::read_to_string(self.state_file()).unwrap();
        let value: toml::Value = toml::from_str(&content).unwrap();
        value["state"]["checkouts"]
            .as_table()
            .unwrap()
            .values()
            .next()
            .unwrap()["base_oid"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    fn head(&self) -> String {
        git2::Repository::open(&self.source)
            .unwrap()
            .head()
            .unwrap()
            .target()
            .unwrap()
            .to_string()
    }

    fn command(&self, command: &str) -> Command {
        let mut cmd = Command::cargo_bin("over").unwrap();
        cmd.env("XDG_STATE_HOME", self.temp.path().join("state"))
            .env("GIT_CONFIG_GLOBAL", self.temp.path().join("gitconfig"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .arg("--home")
            .arg(&self.source)
            .arg(command);
        cmd
    }

    fn apply(&self) -> Command {
        let mut cmd = self.command("apply");
        cmd.args(["ov", "--no-prompt", "--target"]).arg(&self.home);
        cmd
    }
}

#[test]
fn applying_without_a_terminal_fails_and_names_the_recovery_options() {
    let fixture = Fixture::with_missing_base();

    fixture
        .apply()
        .assert()
        .failure()
        .stderr(contains(format!("base commit '{GONE}' no longer exists")))
        .stderr(contains("reflog --all"))
        .stderr(contains("over apply --rebase-base <REV>"));

    assert_eq!(fixture.recorded_base(), GONE);
}

#[test]
fn applying_with_a_rebase_base_gives_the_checkout_that_base() {
    let fixture = Fixture::with_missing_base();

    fixture
        .apply()
        .args(["--rebase-base", "HEAD"])
        .assert()
        .success()
        .stdout(contains("rebased the base"));

    assert_eq!(fixture.recorded_base(), fixture.head());
}

#[test]
fn a_dry_run_reports_the_new_base_without_saving_it() {
    let fixture = Fixture::with_missing_base();

    fixture
        .apply()
        .args(["--rebase-base", "HEAD", "--dry-run"])
        .assert()
        .stdout(contains("would rebase the base"));

    assert_eq!(fixture.recorded_base(), GONE);
}

#[test]
fn a_rebase_base_that_does_not_exist_is_an_error() {
    let fixture = Fixture::with_missing_base();

    fixture
        .apply()
        .args(["--rebase-base", "no-such-branch"])
        .assert()
        .failure()
        .stderr(contains("no-such-branch"));

    assert_eq!(fixture.recorded_base(), GONE);
}

#[test]
fn a_rebase_base_is_not_accepted_in_a_read_only_apply() {
    let fixture = Fixture::with_missing_base();

    fixture
        .apply()
        .args(["--rebase-base", "HEAD", "--read-only"])
        .assert()
        .failure()
        .stderr(contains("--read-only"));
}

#[test]
fn doctor_reports_the_missing_base_without_changing_it() {
    let fixture = Fixture::with_missing_base();

    fixture
        .command("doctor")
        .arg("--target")
        .arg(&fixture.home)
        .assert()
        .failure()
        .stdout(contains("no longer exists").and(contains("over doctor --fix")));

    assert_eq!(fixture.recorded_base(), GONE);
}

#[test]
fn doctor_fix_with_a_rebase_base_repairs_the_checkout() {
    let fixture = Fixture::with_missing_base();

    fixture
        .command("doctor")
        .args(["--fix", "--rebase-base", "HEAD", "--target"])
        .arg(&fixture.home)
        .assert()
        .stdout(contains("rebased the base"));

    assert_eq!(fixture.recorded_base(), fixture.head());
}

#[test]
fn doctor_fix_without_a_terminal_leaves_the_base_alone() {
    let fixture = Fixture::with_missing_base();

    fixture
        .command("doctor")
        .args(["--fix", "--target"])
        .arg(&fixture.home)
        .assert()
        .failure();

    assert_eq!(fixture.recorded_base(), GONE);
}
