//! Helpers shared by integration tests that run Git filters.

// Each test crate includes this module and uses only part of it.
#![allow(dead_code)]

use std::ffi::OsString;
use std::path::Path;
use std::process::Command;

/// `PATH` with the directory of the binary under test first.
///
/// Git runs the `over` command recorded in the filter configuration through
/// `PATH`. Without this, the tests would run whichever `over` is installed on
/// the machine, or fail on a machine that has none.
pub fn path_with_over() -> OsString {
    let binary = assert_cmd::cargo::cargo_bin!("over");
    // The binary always has a parent directory; an empty `PATH` entry would mean the
    // current directory instead.
    let directory = binary
        .parent()
        .expect("the over binary has a parent directory");
    let mut paths = vec![directory.to_path_buf()];
    paths.extend(std::env::split_paths(
        &std::env::var_os("PATH").unwrap_or_default(),
    ));
    std::env::join_paths(paths).expect("PATH entries contain no separator")
}

/// A command that runs the binary under test with that binary resolvable as `over`.
pub fn over_command() -> Command {
    let mut command = Command::new(Path::new(assert_cmd::cargo::cargo_bin!("over")));
    command.env("PATH", path_with_over());
    command
}

/// A `git` command whose filters can run the binary under test as `over`.
pub fn git_command() -> Command {
    let mut command = Command::new("git");
    command.env("PATH", path_with_over());
    command
}

/// The index as virtual checkout commands see it: what Over staged is kept apart from the
/// source repository's own index, so assertions about staging cannot read that one.
pub fn staged_index(repo: &git2::Repository) -> git2::Index {
    let Ok(staged) = repo.refname_to_id("refs/worktree/over/staged") else {
        let mut index = repo.index().unwrap();
        index.read(true).unwrap();
        return index;
    };
    let tree = repo.find_commit(staged).unwrap().tree().unwrap();
    let mut index = git2::Index::new().unwrap();
    index.read_tree(&tree).unwrap();
    index
}

/// Point a `git` command that reads the index at what Over staged, when it staged anything.
/// Commands that write are left on the source index: tests use them to set up their state.
pub fn read_staged(command: &mut Command, source: &Path, args: &[&str]) {
    if !matches!(args.first(), Some(&("show" | "ls-files" | "diff"))) {
        return;
    }
    if let Ok(repo) = git2::Repository::discover(source) {
        let staged = repo.path().join("over").join("index");
        if staged.exists() {
            command.env("GIT_INDEX_FILE", staged);
        }
    }
}
