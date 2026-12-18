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
