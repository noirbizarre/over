//! The cached list of applied overlays (ADR-034): who writes it, who only reads it,
//! and that a wrong or missing list never hides an overlay.

use std::fs;
use std::path::{Path, PathBuf};

use assert_cmd::Command;
use predicates::prelude::PredicateBooleanExt;
use predicates::str::contains;
use tempfile::TempDir;

struct Fixture {
    temp: TempDir,
    source: PathBuf,
    target: PathBuf,
}

impl Fixture {
    /// Three symlink-mode overlays with two files each, nothing applied. The
    /// collection root configures `host_overlay` only when `host` names one.
    fn new(host: Option<&str>) -> Self {
        let temp = TempDir::new().unwrap();
        let source = temp.path().join("source");
        let target = temp.path().join("home");
        fs::create_dir_all(&target).unwrap();
        for name in ["alpha", "beta", "gamma"] {
            let overlay = source.join(name);
            fs::create_dir_all(&overlay).unwrap();
            fs::write(overlay.join("over.yaml"), "target: '~'\nmode: symlink\n").unwrap();
            for file in ["one", "two"] {
                fs::write(overlay.join(format!("{name}-{file}")), "content\n").unwrap();
            }
        }
        if let Some(host) = host {
            fs::write(source.join("over.yaml"), format!("host_overlay: {host}\n")).unwrap();
        }
        // `apply --read-only` insists on a complete Git checkout as its source.
        let repo = git2::Repository::init(&source).unwrap();
        let mut index = repo.index().unwrap();
        index
            .add_all(["*"], git2::IndexAddOption::DEFAULT, None)
            .unwrap();
        let tree = repo.find_tree(index.write_tree().unwrap()).unwrap();
        let signature = git2::Signature::now("Test", "test@example.com").unwrap();
        repo.commit(Some("HEAD"), &signature, &signature, "Initial", &tree, &[])
            .unwrap();
        Self {
            temp,
            source,
            target,
        }
    }

    /// Whether the list names `overlay`. TOML writes a bare key for a plain name.
    fn is_listed(&self, overlay: &str) -> bool {
        let listed = self.listed();
        listed.contains(&format!("overlays.{overlay}]"))
            || listed.contains(&format!("overlays.\"{overlay}\"]"))
    }

    fn cache_dir(&self) -> PathBuf {
        self.temp.path().join("cache")
    }

    fn list(&self) -> PathBuf {
        self.cache_dir().join("over/applied_overlays.toml")
    }

    fn state_dir(&self) -> PathBuf {
        self.temp.path().join("state")
    }

    fn command(&self, verb: &str) -> Command {
        self.command_at(verb, &self.target)
    }

    fn command_at(&self, verb: &str, target: &Path) -> Command {
        let mut command = Command::cargo_bin("over").unwrap();
        command
            .env("NO_COLOR", "1")
            .env("XDG_STATE_HOME", self.state_dir())
            .env("XDG_CACHE_HOME", self.cache_dir())
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", self.temp.path().join("gitconfig"))
            .arg("--home")
            .arg(&self.source)
            .arg(verb)
            .arg("--target")
            .arg(target);
        command
    }

    fn apply(&self, names: &[&str]) {
        self.command("apply")
            .args(names)
            .arg("--no-prompt")
            .assert()
            .success();
    }

    /// Deploy an overlay file without any over command, as a user or another
    /// machine's checkout of the same home directory would.
    #[cfg(unix)]
    fn link_by_hand(&self, overlay: &str, file: &str) {
        std::os::unix::fs::symlink(self.source.join(overlay).join(file), self.target.join(file))
            .unwrap();
    }

    fn listed(&self) -> String {
        fs::read_to_string(self.list()).unwrap_or_default()
    }
}

fn stdout(assertion: assert_cmd::assert::Assert) -> String {
    String::from_utf8(assertion.get_output().stdout.clone()).unwrap()
}

#[test]
fn apply_lists_the_overlays_it_deployed_and_unapply_removes_only_that_overlay() {
    let fixture = Fixture::new(None);
    fixture.apply(&["alpha", "beta"]);
    assert!(fixture.is_listed("alpha") && fixture.is_listed("beta"));
    assert!(!fixture.is_listed("gamma"));

    fixture
        .command("unapply")
        .args(["alpha", "--yes", "--no-prompt"])
        .assert()
        .success();
    assert!(!fixture.is_listed("alpha"));
    assert!(fixture.is_listed("beta"));
}

#[test]
fn a_dry_run_or_read_only_apply_leaves_no_list() {
    let fixture = Fixture::new(None);
    fixture
        .command("apply")
        .args(["alpha", "--dry-run", "--no-prompt"])
        .assert()
        .success();
    assert!(!fixture.cache_dir().exists());
    fixture
        .command("apply")
        .args(["alpha", "--read-only", "--no-prompt"])
        .assert()
        .success();
    assert!(!fixture.cache_dir().exists());
}

#[test]
fn an_unapply_that_cannot_run_leaves_the_list_alone() {
    let fixture = Fixture::new(None);
    fixture.apply(&["alpha"]);
    let before = fixture.listed();
    fixture
        .command("unapply")
        .args(["alpha", "--dry-run"])
        .assert()
        .success();
    assert_eq!(fixture.listed(), before);
}

#[test]
fn status_doctor_and_diff_never_create_the_list_or_its_lock() {
    let fixture = Fixture::new(None);
    for verb in ["status", "diff", "doctor"] {
        // Findings can make the exit status nonzero; only the files matter here.
        fixture
            .command(verb)
            .assert()
            .code(predicates::ord::eq(0).or(predicates::ord::eq(1)));
    }
    assert!(!fixture.cache_dir().exists());
}

#[test]
fn status_for_the_whole_collection_names_how_many_overlays_it_left_out() {
    let fixture = Fixture::new(None);
    let output = stdout(fixture.command("status").arg("--all").assert().success());
    assert!(output.contains("No applied overlays found."), "{output}");
    assert!(
        output.contains("3 overlay(s) are not applied and were not inspected"),
        "{output}"
    );

    fixture.apply(&["beta"]);
    let output = stdout(fixture.command("status").arg("--all").assert().success());
    assert!(output.contains("beta"), "{output}");
    assert!(!output.contains("alpha"), "{output}");
    assert!(
        output.contains("2 overlay(s) are not applied and were not inspected"),
        "{output}"
    );
}

#[test]
fn naming_an_overlay_inspects_it_even_when_it_is_not_applied() {
    let fixture = Fixture::new(None);
    fixture.apply(&["beta"]);
    let output = stdout(fixture.command("status").arg("alpha").assert().success());
    assert!(output.contains("alpha"), "{output}");
    assert!(!output.contains("were not inspected"), "{output}");
}

#[cfg(unix)]
#[test]
fn an_overlay_deployed_by_hand_is_found_when_the_list_is_missing() {
    let fixture = Fixture::new(None);
    fixture.link_by_hand("gamma", "gamma-one");
    assert!(!fixture.list().exists());
    let output = stdout(fixture.command("status").arg("--all").assert().success());
    assert!(output.contains("gamma"), "{output}");
    assert!(!output.contains("alpha"), "{output}");
}

#[cfg(unix)]
#[test]
fn an_overlay_deployed_by_hand_is_found_when_the_list_names_other_overlays() {
    let fixture = Fixture::new(None);
    fixture.apply(&["alpha"]);
    fixture.link_by_hand("gamma", "gamma-one");
    let output = stdout(fixture.command("status").arg("--all").assert().success());
    assert!(output.contains("alpha"), "{output}");
    assert!(output.contains("gamma"), "{output}");
    assert!(!output.contains("beta"), "{output}");
}

#[cfg(unix)]
#[test]
fn an_unreadable_list_is_ignored_and_every_overlay_is_still_judged() {
    let fixture = Fixture::new(None);
    fixture.link_by_hand("gamma", "gamma-one");
    fs::create_dir_all(fixture.list().parent().unwrap()).unwrap();
    fs::write(fixture.list(), "this is not a state file [[[").unwrap();
    let output = stdout(fixture.command("status").arg("--all").assert().success());
    assert!(output.contains("gamma"), "{output}");
    // The broken file is left for the next apply or refresh to replace.
    assert_eq!(fixture.listed(), "this is not a state file [[[");
}

#[test]
fn a_listed_overlay_whose_files_were_removed_is_no_longer_inspected() {
    let fixture = Fixture::new(None);
    fixture.apply(&["alpha"]);
    fs::remove_file(fixture.target.join("alpha-one")).unwrap();
    fs::remove_file(fixture.target.join("alpha-two")).unwrap();
    let output = stdout(fixture.command("status").arg("--all").assert().success());
    assert!(output.contains("No applied overlays found."), "{output}");
}

#[test]
fn a_list_for_another_target_does_not_make_an_overlay_look_applied() {
    let fixture = Fixture::new(None);
    fixture.apply(&["alpha"]);
    let other = fixture.temp.path().join("other-home");
    fs::create_dir_all(&other).unwrap();
    let output = stdout(
        fixture
            .command_at("status", &other)
            .arg("--all")
            .assert()
            .success(),
    );
    assert!(output.contains("No applied overlays found."), "{output}");
}

#[test]
fn doctor_still_errors_for_a_host_overlay_that_is_not_applied_when_the_list_names_others() {
    let fixture = Fixture::new(Some("alpha"));
    fixture.apply(&["beta"]);
    assert!(fixture.is_listed("beta"));
    fixture
        .command("doctor")
        .assert()
        .failure()
        .stdout(contains("alpha: ✘ 1 error(s)"));
}

#[test]
fn doctor_names_an_unapplied_overlay_whose_configuration_fails_it() {
    let fixture = Fixture::new(None);
    fixture.apply(&["beta"]);
    fs::write(
        fixture.source.join("gamma/over.yaml"),
        "target: '~'\nmode: symlink\nuses: [absent]\n",
    )
    .unwrap();

    fixture
        .command("doctor")
        .assert()
        .failure()
        .stdout(contains("gamma: ✘ 1 error(s)"));
}

#[test]
fn doctor_without_a_list_reports_the_same_overlays_as_with_one() {
    let fixture = Fixture::new(Some("alpha"));
    fixture.apply(&["beta"]);
    let with = stdout(fixture.command("doctor").assert().failure());
    fs::remove_dir_all(fixture.cache_dir()).unwrap();
    let without = stdout(fixture.command("doctor").assert().failure());
    // Only the Context rows carry anything that could differ, and they are identical here.
    assert_eq!(with, without);
}

#[test]
fn doctor_refresh_rebuilds_a_deleted_list_and_says_what_it_changed() {
    let fixture = Fixture::new(None);
    fixture.apply(&["alpha", "beta"]);
    fs::remove_dir_all(fixture.cache_dir()).unwrap();

    let output = stdout(
        fixture
            .command("doctor")
            .arg("--refresh")
            .assert()
            .success(),
    );
    assert!(output.contains("Applied overlays list"), "{output}");
    assert!(output.contains("added alpha, beta"), "{output}");
    assert!(fixture.is_listed("alpha") && fixture.is_listed("beta"));
    assert!(!fixture.is_listed("gamma"));

    let output = stdout(
        fixture
            .command("doctor")
            .arg("--refresh")
            .assert()
            .success(),
    );
    assert!(output.contains("refreshed, no change"), "{output}");
}

#[cfg(unix)]
#[test]
fn doctor_refresh_adds_an_overlay_deployed_by_hand_and_drops_one_that_is_gone() {
    let fixture = Fixture::new(None);
    fixture.apply(&["alpha"]);
    fs::remove_file(fixture.target.join("alpha-one")).unwrap();
    fs::remove_file(fixture.target.join("alpha-two")).unwrap();
    fixture.link_by_hand("gamma", "gamma-one");
    let output = stdout(
        fixture
            .command("doctor")
            .arg("--refresh")
            .assert()
            .success(),
    );
    assert!(output.contains("added gamma"), "{output}");
    assert!(output.contains("removed alpha"), "{output}");
}

#[test]
fn doctor_without_refresh_never_rewrites_the_list() {
    let fixture = Fixture::new(None);
    fixture.apply(&["alpha"]);
    let before = fixture.listed();
    let modified = fs::metadata(fixture.list()).unwrap().modified().unwrap();
    fixture.command("doctor").assert().success();
    assert_eq!(fixture.listed(), before);
    assert_eq!(
        fs::metadata(fixture.list()).unwrap().modified().unwrap(),
        modified
    );
}

#[test]
fn deleting_the_cache_directory_never_changes_what_status_reports() {
    let fixture = Fixture::new(None);
    fixture.apply(&["alpha"]);
    let with = stdout(fixture.command("status").arg("--all").assert().success());
    fs::remove_dir_all(fixture.cache_dir()).unwrap();
    let without = stdout(fixture.command("status").arg("--all").assert().success());
    assert_eq!(with, without);
    assert!(
        !without.contains("beta") || without.contains("were not inspected"),
        "{without}"
    );
}

#[test]
fn applying_to_two_targets_keeps_one_list_entry_per_target() {
    let fixture = Fixture::new(None);
    fixture.apply(&["alpha"]);
    let other = fixture.temp.path().join("other-home");
    fs::create_dir_all(&other).unwrap();
    fixture
        .command_at("apply", &other)
        .args(["beta", "--no-prompt"])
        .assert()
        .success();
    let listed = fixture.listed();
    assert_eq!(listed.matches("[[state.scopes]]").count(), 2, "{listed}");
    // Status for the first target still reports only what was applied there.
    let output = stdout(fixture.command("status").arg("--all").assert().success());
    assert!(output.contains("alpha"), "{output}");
    assert!(!output.contains("beta"), "{output}");
}
