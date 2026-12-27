//! Commands find a checkout applied under `--target` without being told the root again.

mod common;

use std::fs;
use std::path::PathBuf;

use assert_cmd::Command;
use rstest::rstest;

struct Fixture {
    temp: tempfile::TempDir,
    source: PathBuf,
    target: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source");
        let target = temp.path().join("alternate");
        fs::create_dir_all(source.join("app")).unwrap();
        fs::create_dir_all(&target).unwrap();
        fs::create_dir_all(temp.path().join("home")).unwrap();
        fs::write(source.join("app/over.toml"), "mode = 'checkout'\n").unwrap();
        fs::write(source.join("app/config"), "content\n").unwrap();
        let repo = git2::Repository::init(&source).unwrap();
        repo.config().unwrap().set_str("user.name", "Test").unwrap();
        repo.config()
            .unwrap()
            .set_str("user.email", "test@example.invalid")
            .unwrap();
        common::commit_all(&repo, "source");
        let fixture = Self {
            temp,
            source,
            target,
        };
        fixture
            .over(&["apply", "app", "--no-prompt", "--target"])
            .arg(&fixture.target)
            .assert()
            .success();
        fixture
    }

    fn over(&self, args: &[&str]) -> Command {
        let mut command = Command::cargo_bin("over").unwrap();
        command
            .current_dir(&self.target)
            .env("HOME", self.temp.path().join("home"))
            .env("USERPROFILE", self.temp.path().join("home"))
            .env_remove("OVER_TARGET")
            .env("XDG_STATE_HOME", self.temp.path().join("state"))
            .env("XDG_CACHE_HOME", self.temp.path().join("cache"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", self.temp.path().join("gitconfig"))
            .arg("--home")
            .arg(&self.source)
            .args(args);
        command
    }
}

#[rstest]
#[case::status(&["status", "app"])]
#[case::diff(&["diff", "app"])]
#[case::sync(&["sync", "app", "--no-prompt"])]
#[case::doctor(&["doctor"])]
#[case::log(&["log", "app"])]
#[case::mv(&["mv", "--overlay", "app", "config", "renamed"])]
fn a_command_uses_the_root_a_checkout_was_applied_under(#[case] args: &[&str]) {
    Fixture::new().over(args).assert().success();
}

#[test]
fn add_takes_a_file_from_the_root_a_checkout_was_applied_under() {
    let fixture = Fixture::new();
    fs::write(fixture.target.join("new"), "new\n").unwrap();

    fixture
        .over(&["add", "--overlay", "app", "new"])
        .assert()
        .success();

    fixture.over(&["status", "app"]).assert().success();
}

// Windows looks the home directory up without reading these variables.
#[cfg(unix)]
#[rstest]
#[case::status(&["status", "~/config"])]
#[case::diff(&["diff", "~/config"])]
#[case::commit(&["commit", "~/config", "--no-prompt"])]
fn a_quoted_tilde_names_a_file_below_the_home_directory(#[case] args: &[&str]) {
    let fixture = Fixture::new();
    fs::write(fixture.target.join("config"), "edited\n").unwrap();

    fixture
        .over(args)
        // The deployment stands in for the home directory, away from the current one.
        .current_dir(fixture.temp.path())
        .env("HOME", &fixture.target)
        .env("USERPROFILE", &fixture.target)
        .assert()
        .success();
}

#[cfg(unix)]
#[rstest]
#[case::file(&["config", "renamed"])]
#[case::into_the_root(&["nested/file", "."])]
fn mv_accepts_the_resolved_spelling_of_a_target_reached_through_a_symlink(#[case] paths: &[&str]) {
    let mut fixture = Fixture::new();
    fixture
        .over(&["unapply", "app", "--yes"])
        .assert()
        .success();
    fs::create_dir_all(fixture.source.join("app/nested")).unwrap();
    fs::write(fixture.source.join("app/nested/file"), "nested\n").unwrap();
    common::commit_all(&git2::Repository::open(&fixture.source).unwrap(), "nested");
    // Apply through a symlinked parent, then work from the directory it resolves to.
    let link = fixture.temp.path().join("link");
    std::os::unix::fs::symlink(fixture.temp.path(), &link).unwrap();
    fixture
        .over(&["apply", "app", "--no-prompt", "--target"])
        .arg(link.join("alternate"))
        .assert()
        .success();
    fixture.target = fixture.target.canonicalize().unwrap();

    fixture
        .over(&["mv", "--overlay", "app"])
        .args(paths)
        .assert()
        .success();
}

#[test]
fn git_config_uses_the_root_a_checkout_was_applied_under() {
    let fixture = Fixture::new();
    // `over git` runs inside a repository; this one sits below the applied target.
    git2::Repository::init(fixture.target.join("repository")).unwrap();

    fixture
        .over(&["git", "config", "diff", "--overlay", "app"])
        .current_dir(fixture.target.join("repository"))
        .assert()
        // Reaching the declaration check means the repository was located under the root.
        .stderr(predicates::str::contains("no Git declaration"));
}
