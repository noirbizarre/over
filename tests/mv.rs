//! `over mv` moves tracked checkout files and stages the rename in the source index.

mod common;

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};

use pretty_assertions::assert_eq;
use tempfile::TempDir;

struct Fixture {
    temp: TempDir,
    source: PathBuf,
    target: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let temp = TempDir::new().unwrap();
        let source = temp.path().join("source");
        let target = temp.path().join("target");
        fs::create_dir_all(source.join("ov/dir/nested")).unwrap();
        fs::write(source.join("ov/over.toml"), "mode = 'checkout'\n").unwrap();
        for name in ["file", "other", "dir/one", "dir/nested/two"] {
            fs::write(source.join("ov").join(name), format!("{name}\n")).unwrap();
        }
        let fixture = Self {
            temp,
            source,
            target,
        };
        fixture.git(&["init", "-q"]);
        fixture.git(&["config", "user.name", "Test"]);
        fixture.git(&["config", "user.email", "test@example.com"]);
        fixture.git(&["config", "core.autocrlf", "false"]);
        // Background maintenance would rewrite the index while the tests read it.
        fixture.git(&["config", "gc.auto", "0"]);
        fixture.git(&["config", "maintenance.auto", "false"]);
        fixture.git(&["add", "."]);
        fixture.git(&["commit", "-qm", "initial"]);
        common::integrate_on_commit(&fixture.source);
        let output = fixture
            .command("apply")
            .args(["ov", "--no-prompt"])
            .output()
            .unwrap();
        common::checked(output);
        fixture
    }

    fn environment(&self, command: &mut Command) {
        command
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", self.temp.path().join("gitconfig"))
            .env("XDG_STATE_HOME", self.temp.path().join("state"));
        for name in ["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE"] {
            command.env_remove(name);
        }
    }

    fn git(&self, args: &[&str]) -> String {
        let mut command = Command::new("git");
        self.environment(&mut command);
        common::read_staged(&mut command, &self.source, args);
        let output = common::checked(
            command
                .current_dir(&self.source)
                .args(args)
                .output()
                .unwrap(),
        );
        String::from_utf8(output.stdout).unwrap()
    }

    fn command(&self, name: &str) -> Command {
        let mut command = Command::new(assert_cmd::cargo::cargo_bin!("over"));
        self.environment(&mut command);
        command.arg("--home").arg(&self.source).arg(name);
        // `commit` reads the target root from the recorded checkout and accepts no flag for it.
        if name != "commit" {
            command.arg("--target").arg(&self.target);
        }
        command
    }

    /// Run `over mv` with paths relative to the target directory.
    fn mv(&self, options: &[&str], paths: &[&str]) -> Output {
        let mut command = self.command("mv");
        command.args(["--overlay", "ov"]).args(options);
        for path in paths {
            command.arg(self.target.join(path));
        }
        command.output().unwrap()
    }

    /// The staged changes, with renames detected.
    fn staged(&self) -> String {
        self.git(&["diff", "--cached", "-M", "--name-status"])
    }
}

fn failed(output: &Output) -> String {
    assert!(!output.status.success(), "the command should have failed");
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn moving_a_file_renames_it_and_stages_the_rename_in_the_source_index() {
    let fixture = Fixture::new();
    common::checked(fixture.mv(&[], &["file", "renamed"]));
    assert!(!fixture.target.join("file").exists());
    assert_eq!(
        fs::read_to_string(fixture.target.join("renamed")).unwrap(),
        "file\n"
    );
    assert_eq!(fixture.staged(), "R100\tov/file\tov/renamed\n");
}

#[test]
fn the_source_working_tree_is_left_for_the_commit_to_update() {
    let fixture = Fixture::new();
    common::checked(fixture.mv(&[], &["file", "renamed"]));
    // Like `over add`, only the index changes; `over commit` publishes the working tree.
    assert!(fixture.source.join("ov/file").exists());
    assert!(!fixture.source.join("ov/renamed").exists());
}

#[test]
fn unstaged_edits_to_the_target_stay_unstaged_at_the_new_path() {
    let fixture = Fixture::new();
    fs::write(fixture.target.join("file"), "edited\n").unwrap();
    common::checked(fixture.mv(&[], &["file", "renamed"]));
    assert_eq!(
        fs::read_to_string(fixture.target.join("renamed")).unwrap(),
        "edited\n"
    );
    // As with `git mv`, the index entry keeps the content it had before the rename.
    assert_eq!(fixture.git(&["show", ":ov/renamed"]), "file\n");
}

#[test]
fn several_sources_are_moved_into_a_destination_directory() {
    let fixture = Fixture::new();
    common::checked(fixture.mv(&[], &["file", "other", "dir"]));
    assert!(fixture.target.join("dir/file").is_file());
    assert!(fixture.target.join("dir/other").is_file());
    assert!(!fixture.target.join("file").exists());
    assert_eq!(
        fixture.staged(),
        "R100\tov/file\tov/dir/file\nR100\tov/other\tov/dir/other\n"
    );
}

#[test]
fn moving_a_directory_moves_its_tracked_files_and_removes_the_emptied_directories() {
    let fixture = Fixture::new();
    common::checked(fixture.mv(&[], &["dir", "moved"]));
    assert!(!fixture.target.join("dir").exists());
    assert_eq!(
        fs::read_to_string(fixture.target.join("moved/nested/two")).unwrap(),
        "dir/nested/two\n"
    );
    assert_eq!(
        fixture.staged(),
        "R100\tov/dir/nested/two\tov/moved/nested/two\nR100\tov/dir/one\tov/moved/one\n"
    );
}

#[test]
fn untracked_files_in_a_moved_directory_stay_where_they_are() {
    let fixture = Fixture::new();
    fs::write(fixture.target.join("dir/untracked"), "mine\n").unwrap();
    common::checked(fixture.mv(&[], &["dir", "moved"]));
    // The overlay does not own the file, so the directory it sits in is not removed either.
    assert_eq!(
        fs::read_to_string(fixture.target.join("dir/untracked")).unwrap(),
        "mine\n"
    );
    assert!(fixture.target.join("moved/one").is_file());
}

#[test]
fn a_file_that_is_not_tracked_cannot_be_moved() {
    let fixture = Fixture::new();
    fs::write(fixture.target.join("loose"), "loose\n").unwrap();
    let stderr = failed(&fixture.mv(&[], &["loose", "elsewhere"]));
    assert!(stderr.contains("loose"), "{stderr}");
    assert!(fixture.target.join("loose").exists());
    assert!(!fixture.target.join("elsewhere").exists());
    assert_eq!(fixture.staged(), "");
}

#[test]
fn an_existing_destination_needs_force() {
    let fixture = Fixture::new();
    let stderr = failed(&fixture.mv(&[], &["file", "other"]));
    assert!(stderr.contains("--force"), "{stderr}");
    assert_eq!(
        fs::read_to_string(fixture.target.join("other")).unwrap(),
        "other\n"
    );

    common::checked(fixture.mv(&["--force"], &["file", "other"]));
    assert!(!fixture.target.join("file").exists());
    assert_eq!(
        fs::read_to_string(fixture.target.join("other")).unwrap(),
        "file\n"
    );
}

#[test]
fn a_destination_directory_that_does_not_exist_is_refused_for_a_single_file() {
    let fixture = Fixture::new();
    let stderr = failed(&fixture.mv(&[], &["file", "missing/renamed"]));
    assert!(stderr.contains("does not exist"), "{stderr}");
    assert!(fixture.target.join("file").exists());
}

#[test]
fn a_destination_outside_the_checkout_is_refused() {
    let fixture = Fixture::new();
    let outside = fixture.temp.path().join("outside");
    let output = fixture
        .command("mv")
        .args(["--overlay", "ov"])
        .arg(fixture.target.join("file"))
        .arg(&outside)
        .output()
        .unwrap();
    let stderr = failed(&output);
    assert!(stderr.contains("outside"), "{stderr}");
    assert!(fixture.target.join("file").exists());
}

#[test]
fn a_dry_run_changes_neither_the_target_nor_the_index() {
    let fixture = Fixture::new();
    let output = common::checked(fixture.mv(&["--dry-run"], &["file", "renamed"]));
    assert!(String::from_utf8_lossy(&output.stdout).contains("Would move"));
    assert!(fixture.target.join("file").exists());
    assert!(!fixture.target.join("renamed").exists());
    assert_eq!(fixture.staged(), "");
}

#[test]
fn a_failure_to_update_the_source_index_moves_the_files_back() {
    let fixture = Fixture::new();
    // A lock held by another process makes the index impossible to publish.
    fs::create_dir_all(fixture.source.join(".git/over")).unwrap();
    fs::write(fixture.source.join(".git/over/index.lock"), "").unwrap();
    failed(&fixture.mv(&[], &["dir", "moved"]));
    assert_eq!(
        fs::read_to_string(fixture.target.join("dir/nested/two")).unwrap(),
        "dir/nested/two\n"
    );
    assert!(!fixture.target.join("moved").exists());
}

#[test]
fn the_index_matches_the_one_git_mv_produces() {
    let fixture = Fixture::new();
    let clone = fixture.temp.path().join("git-mv");
    fixture.git(&["clone", "-q", ".", clone.to_str().unwrap()]);
    let git_in_clone = |args: &[&str]| {
        let mut command = Command::new("git");
        fixture.environment(&mut command);
        let output = common::checked(command.current_dir(&clone).args(args).output().unwrap());
        String::from_utf8(output.stdout).unwrap()
    };
    git_in_clone(&["mv", "ov/dir", "ov/moved"]);
    let expected = git_in_clone(&["ls-files", "--stage"]);

    common::checked(fixture.mv(&[], &["dir", "moved"]));
    // Mode, blob and path of every entry, exactly as `git mv` records them.
    assert_eq!(fixture.git(&["ls-files", "--stage"]), expected);
}

/// A second machine: its own clone of the source, applied to its own target.
struct Peer {
    home: PathBuf,
    target: PathBuf,
}

impl Peer {
    fn new(fixture: &Fixture) -> Self {
        let home = fixture.temp.path().join("peer-source");
        let target = fixture.temp.path().join("peer-target");
        fixture.git(&["clone", "-q", ".", home.to_str().unwrap()]);
        let peer = Self { home, target };
        common::checked(
            peer.command(fixture, &["apply", "ov", "--no-prompt"])
                .output()
                .unwrap(),
        );
        peer
    }

    fn command(&self, fixture: &Fixture, args: &[&str]) -> Command {
        let mut command = Command::new(assert_cmd::cargo::cargo_bin!("over"));
        fixture.environment(&mut command);
        // A separate state directory: the peer's checkouts are not the fixture's.
        command
            .env("XDG_STATE_HOME", fixture.temp.path().join("peer-state"))
            .arg("--home")
            .arg(&self.home)
            .args(args)
            .arg("--target")
            .arg(&self.target);
        command
    }
}

#[test]
fn a_committed_move_reaches_another_checkout_as_a_move_when_it_syncs() {
    let fixture = Fixture::new();
    let peer = Peer::new(&fixture);
    assert!(peer.target.join("dir/one").is_file());

    common::checked(fixture.mv(&[], &["dir", "moved"]));
    common::checked(
        fixture
            .command("commit")
            .args(["ov", "--message", "rename"])
            .output()
            .unwrap(),
    );

    // The peer receives the commit the way a user would, then syncs.
    let mut pull = Command::new("git");
    fixture.environment(&mut pull);
    common::checked(
        pull.current_dir(&peer.home)
            .args(["pull", "-q", fixture.source.to_str().unwrap(), "HEAD"])
            .output()
            .unwrap(),
    );
    common::checked(
        peer.command(&fixture, &["sync", "ov", "--no-prompt"])
            .output()
            .unwrap(),
    );

    assert!(!peer.target.join("dir/one").exists());
    assert!(!peer.target.join("dir/nested/two").exists());
    // `over sync` leaves the emptied directories behind for any source rename, including one
    // made with a plain `git mv`, so they are deliberately not asserted here.
    assert_eq!(
        fs::read_to_string(peer.target.join("moved/nested/two")).unwrap(),
        "dir/nested/two\n"
    );
    assert_eq!(
        fs::read_to_string(peer.target.join("moved/one")).unwrap(),
        "dir/one\n"
    );
}

#[test]
fn syncing_the_checkout_that_made_the_move_keeps_the_file_at_its_new_path() {
    let fixture = Fixture::new();
    common::checked(fixture.mv(&[], &["file", "renamed"]));
    // `over sync` refuses to run over staged changes, so the rename is committed first.
    common::checked(
        fixture
            .command("commit")
            .args(["ov", "--message", "rename"])
            .output()
            .unwrap(),
    );
    common::checked(
        fixture
            .command("sync")
            .args(["ov", "--no-prompt"])
            .output()
            .unwrap(),
    );
    assert!(!fixture.target.join("file").exists());
    assert_eq!(
        fs::read_to_string(fixture.target.join("renamed")).unwrap(),
        "file\n"
    );
}

#[test]
fn a_move_can_be_committed() {
    let fixture = Fixture::new();
    common::checked(fixture.mv(&[], &["file", "renamed"]));
    common::checked(
        fixture
            .command("commit")
            .args(["ov", "--message", "rename"])
            .output()
            .unwrap(),
    );
    assert_eq!(
        fixture.git(&["show", "--name-status", "-M", "--format=", "HEAD"]),
        "R100\tov/file\tov/renamed\n"
    );
    assert!(fixture.source.join("ov/renamed").exists());
    assert!(!fixture.source.join("ov/file").exists());
}
