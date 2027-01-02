//! Every command follows the same color rules, for each output stream.

mod common;

use std::fs;
use std::process::{Command, Output};

use pretty_assertions::assert_eq;
use rstest::rstest;
use tempfile::TempDir;

/// An overlay with one committed file, in a source repository with one commit.
struct Fixture {
    temp: TempDir,
}

impl Fixture {
    fn new() -> Self {
        let temp = TempDir::new().unwrap();
        let source = temp.path().join("source");
        fs::create_dir_all(source.join("ov")).unwrap();
        fs::create_dir_all(temp.path().join("target")).unwrap();
        fs::write(
            source.join("ov/over.toml"),
            "target = '~'\nmaterialize = 'checkout'\n[data]\nname = 'value'\n",
        )
        .unwrap();
        fs::write(source.join("ov/file"), "before\n").unwrap();
        let repo = git2::Repository::init(&source).unwrap();
        common::commit_all(&repo, "initial");
        Self { temp }
    }

    /// Isolated from the color settings of the shell or CI job that runs the tests.
    fn isolate(&self, command: &mut Command) {
        for name in ["NO_COLOR", "FORCE_COLOR", "CLICOLOR_FORCE", "CLICOLOR"] {
            command.env_remove(name);
        }
        command
            .current_dir(self.temp.path())
            .env("TERM", "xterm-256color")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", self.temp.path().join("gitconfig"))
            .env("GIT_PAGER", "cat")
            .env("XDG_STATE_HOME", self.temp.path().join("state"))
            .env("OVER_HOME", self.temp.path().join("source"))
            .env("OVER_TARGET", self.temp.path().join("target"));
    }

    fn over(&self, args: &[&str]) -> Command {
        let mut command = common::over_command();
        self.isolate(&mut command);
        command.args(args);
        command
    }

    fn apply(&self) {
        common::checked(self.over(&["apply", "ov", "--no-prompt"]).output().unwrap());
    }
}

fn has_color(bytes: &[u8]) -> bool {
    bytes.contains(&0x1b)
}

#[rstest]
#[case::pipe(&[], &[], false)]
#[case::force_color(&[("FORCE_COLOR", "1")], &[], true)]
#[case::force_color_disabled(&[("FORCE_COLOR", "0"), ("CLICOLOR_FORCE", "1")], &[], false)]
#[case::clicolor_force(&[("CLICOLOR_FORCE", "1")], &[], true)]
#[case::no_color_wins(&[("NO_COLOR", "1"), ("CLICOLOR_FORCE", "1")], &[], false)]
#[case::empty_no_color_is_unset(&[("NO_COLOR", ""), ("CLICOLOR_FORCE", "1")], &[], true)]
#[case::color_option_wins(&[("NO_COLOR", "1")], &["--color"], true)]
#[case::no_color_option_wins(&[("FORCE_COLOR", "1")], &["--no-color"], false)]
fn every_command_and_stream_follows_the_same_color_rules(
    #[case] variables: &[(&str, &str)],
    #[case] options: &[&str],
    #[case] colored: bool,
) {
    let fixture = Fixture::new();
    fixture.apply();
    let run = |args: &[&str]| -> Output {
        fixture
            .over(args)
            .args(options)
            .envs(variables.iter().copied())
            .output()
            .unwrap()
    };
    for args in [
        &["log"][..],
        &["status", "ov"],
        &["list"],
        &["--help"],
        &["status", "--help"],
        // Without a subcommand, the help does not come from a parser error.
        &[],
    ] {
        let output = common::checked(run(args));
        assert_eq!(has_color(&output.stdout), colored, "{args:?}: {output:?}");
    }
    for args in [
        // An error of the command, then one of the argument parser.
        &["diff", "missing"][..],
        &["status", "--unknown"],
    ] {
        let output = run(args);
        assert!(!output.status.success(), "{args:?}");
        assert_eq!(has_color(&output.stderr), colored, "{args:?}: {output:?}");
    }
}

#[rstest]
#[case::data(&["data", "ov"])]
#[case::lint(&["lint", "ov", "--json"])]
#[case::short_status(&["status", "ov", "--short"])]
fn output_read_by_programs_stays_plain_when_redirected(#[case] args: &[&str]) {
    let fixture = Fixture::new();
    fixture.apply();
    fs::write(fixture.temp.path().join("target/file"), "after\n").unwrap();
    let output = common::checked(
        fixture
            .over(args)
            .arg("--color")
            .env("FORCE_COLOR", "3")
            .output()
            .unwrap(),
    );
    assert!(!output.stdout.is_empty());
    assert!(!has_color(&output.stdout), "{output:?}");
}

#[rstest]
#[case::automatic(&[], true)]
#[case::disabled(&["--no-color"], false)]
#[cfg(unix)]
fn json_on_a_terminal_is_indented_and_follows_the_color_option(
    #[case] options: &[&str],
    #[case] colored: bool,
) {
    let fixture = Fixture::new();
    let mut command = Command::new("python3");
    fixture.isolate(&mut command);
    let output = common::checked(
        command
            .args(["-c", include_str!("fixtures/age-pty.py"), "[]"])
            .arg(assert_cmd::cargo::cargo_bin!("over"))
            // A tool-manager shim for `python3` can restore the variables of the developer.
            .arg("--home")
            .arg(fixture.temp.path().join("source"))
            .args(["data", "ov"])
            .args(options)
            .output()
            .unwrap(),
    );
    let output = String::from_utf8(output.stdout).unwrap();
    // The spinner also writes escape sequences, so look at the value itself.
    assert_eq!(
        output.contains("\x1b[32m\"value\"\x1b[0m"),
        colored,
        "{output:?}"
    );
    let plain = console::strip_ansi_codes(&output).replace("\r\n", "\n");
    assert!(plain.contains("\n  "), "{plain}");
}

#[rstest]
#[case::git_decides(&[], false)]
#[case::option(&["--color"], true)]
fn the_color_option_reaches_the_diff_that_git_prints(
    #[case] options: &[&str],
    #[case] colored: bool,
) {
    let fixture = Fixture::new();
    fixture.apply();
    fs::write(fixture.temp.path().join("target/file"), "after\n").unwrap();
    let output = common::checked(
        fixture
            .over(&["diff", "ov"])
            .args(options)
            .output()
            .unwrap(),
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("after"));
    assert_eq!(has_color(&output.stdout), colored, "{output:?}");
}

#[test]
fn the_no_color_option_replaces_the_color_settings_of_git() {
    let fixture = Fixture::new();
    fixture.apply();
    fs::write(
        fixture.temp.path().join("gitconfig"),
        "[color]\n\tui = always\n",
    )
    .unwrap();
    fs::write(fixture.temp.path().join("target/file"), "after\n").unwrap();
    for (options, colored) in [(&[][..], true), (&["--no-color"], false)] {
        let output = common::checked(
            fixture
                .over(&["diff", "ov"])
                .args(options)
                .output()
                .unwrap(),
        );
        assert_eq!(has_color(&output.stdout), colored, "{output:?}");
    }
}

#[rstest]
#[case::together(&["--color", "--no-color", "list"])]
#[case::around_the_command(&["--color", "list", "--no-color"])]
fn the_two_color_options_cannot_be_combined(#[case] args: &[&str]) {
    let output = Fixture::new().over(args).output().unwrap();
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    let error = String::from_utf8(output.stderr).unwrap();
    assert!(error.contains("cannot be used with"), "{error}");
}
