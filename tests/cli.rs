mod common;

use std::path::{Path, PathBuf};
use std::{error::Error, fs};

use assert_cmd::Command;
use predicates::prelude::PredicateBooleanExt;
use predicates::str::contains;
use rstest::rstest;
use tempfile::TempDir;

type TestResult = Result<(), Box<dyn Error>>;

#[rstest]
#[case::root(vec!["--help"])]
#[case::implicit_root(vec![])]
#[case::git(vec!["git", "--help"])]
#[case::git_config(vec!["git", "config", "--help"])]
#[case::crypt(vec!["crypt", "--help"])]
#[case::crypt_filter(vec!["crypt", "filter", "--help"])]
#[case::user(vec!["user", "--help"])]
#[case::user_key(vec!["user", "key", "--help"])]
#[case::key(vec!["key", "--help"])]
#[case::secret(vec!["secret", "--help"])]
fn help_lists_commands_alphabetically_without_a_help_subcommand(
    #[case] args: Vec<&str>,
) -> TestResult {
    let output = Command::cargo_bin("over")?
        .env("NO_COLOR", "1")
        .env_remove("CLICOLOR_FORCE")
        .args(&args)
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let output = String::from_utf8(output)?;
    let commands = output
        .split_once("Commands:\n")
        .expect("help should list commands")
        .1
        .lines()
        .take_while(|line| !line.trim().is_empty())
        // Wrapped descriptions continue on deeper-indented lines that name no command.
        .filter(|line| !line.starts_with("   "))
        .map(|line| line.split_whitespace().next().unwrap())
        .collect::<Vec<_>>();
    let mut sorted = commands.clone();
    sorted.sort_unstable();
    assert!(!commands.is_empty(), "{output}");
    assert_eq!(commands, sorted, "{args:?}: {output}");
    assert!(!commands.contains(&"help"), "{output}");
    assert!(output.contains("--help"), "{output}");
    Ok(())
}

#[rstest]
#[case::root(vec!["help"])]
#[case::nested(vec!["user", "help"])]
fn the_help_subcommand_is_not_accepted(#[case] args: Vec<&str>) -> TestResult {
    Command::cargo_bin("over")?.args(args).assert().failure();
    Ok(())
}

#[cfg(unix)]
#[test]
fn missing_overlay_styles_the_name_and_directory_without_decorative_quotes() -> TestResult {
    let home = TempDir::new()?;
    let run = |colored: bool| -> Result<String, Box<dyn Error>> {
        let mut command = Command::cargo_bin("over")?;
        command.env("HOME", home.path());
        if colored {
            command.env_remove("NO_COLOR").env("CLICOLOR_FORCE", "1");
        } else {
            command.env("NO_COLOR", "1").env_remove("CLICOLOR_FORCE");
        }
        let output = command
            .arg("--home")
            .arg(home.path().join("source dir"))
            .args(["diff", "apps/kittyy"])
            .assert()
            .failure()
            .get_output()
            .stderr
            .clone();
        Ok(String::from_utf8(output)?)
    };
    let plain = run(false)?;
    let colored = run(true)?;
    assert!(
        plain.contains(
            "overlay apps/kittyy not found (no such directory: ~/source dir/apps/kittyy)"
        ),
        "{plain}"
    );
    assert!(colored.contains("\x1b[36mapps/kittyy\x1b["), "{colored:?}");
    assert!(
        colored.contains("\x1b[34m~/source dir/apps/kittyy\x1b["),
        "{colored:?}"
    );
    assert_eq!(console::strip_ansi_codes(&colored), plain);
    Ok(())
}

#[rstest]
#[case::root(vec!["--help"])]
#[case::nested(vec!["user", "key", "--help"])]
#[case::implicit(vec![])]
fn help_uses_foreground_colors_only_when_enabled(#[case] args: Vec<&str>) -> TestResult {
    for colored in [false, true] {
        let output = Command::cargo_bin("over")?
            .env_remove("NO_COLOR")
            .env("CLICOLOR_FORCE", if colored { "1" } else { "0" })
            .env("CLICOLOR", "0")
            .args(&args)
            .assert()
            .success()
            .get_output()
            .stdout
            .clone();
        let output = String::from_utf8(output)?;
        assert_eq!(output.contains("\x1b[36m"), colored, "{output:?}");
        if !colored {
            assert!(!output.contains('\x1b'));
        }
    }
    Command::cargo_bin("over")?
        .env("NO_COLOR", "1")
        .env_remove("CLICOLOR_FORCE")
        .args(args)
        .assert()
        .success()
        .stdout(contains("\x1b").not());
    Ok(())
}

#[cfg(unix)]
#[rstest]
#[case::top_level(vec!["--help"])]
#[case::subcommand(vec!["status", "--help"])]
#[case::implicit_help(vec![])]
fn help_abbreviates_environment_paths_without_changing_their_values(
    #[case] args: Vec<&str>,
) -> TestResult {
    let home = TempDir::new()?;
    Command::cargo_bin("over")?
        .env("HOME", home.path())
        .env("OVER_HOME", home.path().join("source"))
        .env("NO_COLOR", "1")
        .args(args)
        .assert()
        .success()
        .stdout(contains("OVER_HOME=~/source"))
        .stdout(contains(home.path().display().to_string()).not());
    Ok(())
}

#[cfg(unix)]
#[test]
fn argument_errors_abbreviate_paths_and_keep_the_parser_exit_code() -> TestResult {
    let home = TempDir::new()?;
    let argument = home.path().join("unexpected");
    Command::cargo_bin("over")?
        .env("HOME", home.path())
        .env("NO_COLOR", "1")
        .arg("init")
        .arg("source")
        .arg(&argument)
        .assert()
        .code(2)
        .stdout("")
        .stderr(contains("~/unexpected"))
        .stderr(contains(home.path().display().to_string()).not());
    Ok(())
}

// Unix home discovery honors child HOME; Windows uses the account's known folder.
#[cfg(unix)]
#[rstest]
#[case::inside_home("home/target", "~/target")]
#[case::outside_home("elsewhere", "")]
#[case::similar_prefix("home-other/target", "")]
#[case::space_in_sibling_name("home backup/target", "")]
fn human_reports_shorten_only_paths_inside_the_user_home(
    #[case] target_relative: &str,
    #[case] abbreviated: &str,
) -> TestResult {
    let temp = TempDir::new()?;
    let home = temp.path().join("home");
    let source = home.join("source");
    let target = temp.path().join(target_relative);
    fs::create_dir_all(source.join("selected"))?;
    fs::create_dir_all(&target)?;
    fs::write(source.join("selected/over.toml"), "target = '~'\n")?;
    fs::write(source.join("selected/file"), "content")?;
    let expected_target = if abbreviated.is_empty() {
        target.display().to_string()
    } else {
        abbreviated.to_owned()
    };
    let command = |verb: &str| -> Result<Command, Box<dyn Error>> {
        let mut command = Command::cargo_bin("over")?;
        command
            .env("HOME", &home)
            .env("NO_COLOR", "1")
            .env("XDG_STATE_HOME", home.join("state"))
            .env("XDG_CACHE_HOME", home.join("cache"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", home.join(".gitconfig"))
            .arg("--home")
            .arg(&source)
            .args(["--verbose", verb]);
        // Doctor checks every overlay and accepts no overlay name.
        if verb != "doctor" {
            command.arg("selected");
        }
        command.arg("--target").arg(&target);
        Ok(command)
    };
    command("status")?
        .assert()
        .success()
        .stdout(contains("~/source/selected"))
        .stdout(contains(&expected_target))
        .stdout(contains(format!("{}/", home.display())).not());
    command("doctor")?
        .assert()
        .success()
        .stdout(contains("~/state/over"))
        .stdout(contains(format!("{}/", home.display())).not());
    command("apply")?
        .arg("--debug")
        .assert()
        .success()
        .stdout(contains(&expected_target))
        .stdout(contains(format!("{}/", home.display())).not())
        .stderr(contains("~/source"))
        .stderr(contains(format!("{}/", home.display())).not());
    // The display transformation must not redirect deployment to a literal `~` directory.
    assert_eq!(
        fs::read_link(target.join("file"))?,
        source.join("selected/file")
    );
    Ok(())
}

#[cfg(unix)]
#[test]
fn lint_json_retains_paths_that_human_diagnostics_abbreviate() -> TestResult {
    let home = TempDir::new()?;
    let source = home.path().join("source");
    fs::create_dir_all(source.join("broken"))?;
    fs::write(
        source.join("broken/over.toml"),
        "[[rules]]\npath = 'file'\nmode = 'checkout'\n",
    )?;
    fs::write(source.join("broken/file"), "content")?;
    let command = || -> Result<Command, Box<dyn Error>> {
        let mut command = Command::cargo_bin("over")?;
        command
            .env("HOME", home.path())
            .env("NO_COLOR", "1")
            .arg("--home")
            .arg(&source)
            .args(["lint", "broken"]);
        Ok(command)
    };
    command()?
        .assert()
        .failure()
        .stdout(contains("~/source/broken"))
        .stdout(contains(home.path().display().to_string()).not());
    let output = command()?
        .arg("--json")
        .assert()
        .failure()
        .get_output()
        .stdout
        .clone();
    let json: serde_json::Value = serde_json::from_slice(&output)?;
    assert!(
        json["diagnostics"]
            .to_string()
            .contains(&source.display().to_string())
    );
    Ok(())
}

#[cfg(unix)]
#[test]
fn command_errors_and_debug_logs_shorten_paths_without_changing_error_causes() -> TestResult {
    let home = TempDir::new()?;
    let source = home.path().join("missing");
    Command::cargo_bin("over")?
        .env("HOME", home.path())
        .env("NO_COLOR", "1")
        .arg("--home")
        .arg(&source)
        .args(["--debug", "init"])
        .assert()
        .failure()
        .stderr(contains("~/missing"))
        .stderr(contains(home.path().display().to_string()).not());
    Ok(())
}

#[cfg(unix)]
#[test]
fn generated_descriptors_keep_literal_paths_beneath_the_user_home() -> TestResult {
    let home = TempDir::new()?;
    let source = home.path().join("source");
    fs::create_dir_all(&source)?;
    let target = home.path().join("literal-target");
    Command::cargo_bin("over")?
        .env("HOME", home.path())
        .env("NO_COLOR", "1")
        .arg("--home")
        .arg(&source)
        .args(["new", "selected", "--dry-run"])
        .arg(&target)
        .assert()
        .success()
        .stdout(contains(format!("target = \"{}\"", target.display())))
        .stdout(contains("~/literal-target"));
    assert!(!source.join("selected").exists());
    Ok(())
}

#[cfg(unix)]
#[test]
fn repository_summaries_shorten_paths_while_history_keeps_commit_subjects() -> TestResult {
    let home = TempDir::new()?;
    let source = home.path().join("source");
    let repo = git2::Repository::init(&source)?;
    fs::write(source.join("over.toml"), "mode = 'checkout'\n")?;
    fs::write(source.join("file"), "content")?;
    let mut index = repo.index()?;
    index.add_path(Path::new("file"))?;
    let tree = repo.find_tree(index.write_tree()?)?;
    let signature = git2::Signature::now("Test", "test@example.com")?;
    let subject = format!("Record {}", home.path().join("literal/subject").display());
    repo.commit(Some("HEAD"), &signature, &signature, &subject, &tree, &[])?;
    let command = |verb: &str| -> Result<Command, Box<dyn Error>> {
        let mut command = Command::cargo_bin("over")?;
        command
            .current_dir(home.path())
            .env("HOME", home.path())
            .env("NO_COLOR", "1")
            .arg("--home")
            .arg(&source)
            .arg(verb);
        Ok(command)
    };
    command("init")?
        .assert()
        .success()
        .stdout(contains("Validated existing Over repository at ~/source"));
    command("log")?
        .assert()
        .success()
        .stdout(contains(&subject));
    Ok(())
}

#[rstest]
#[case("add")]
#[case("apply")]
#[case("diff")]
#[case("doctor")]
#[case("lint")]
#[case("log")]
#[case("restore")]
#[case("status")]
#[case("show")]
#[case("sync")]
#[case("unapply")]
fn destination_options_advertise_target_and_reject_the_removed_root_flag(
    #[case] command: &str,
) -> TestResult {
    Command::cargo_bin("over")?
        .args([command, "--help"])
        .env_remove("OVER_TARGET")
        .assert()
        .success()
        .stdout(contains("--target <TARGET>"))
        .stdout(contains("OVER_TARGET"))
        .stdout(contains("--root").not());
    // Doctor always checks everything, so it has no operand to put before the flag.
    let operand: &[&str] = if command == "doctor" { &[] } else { &["file"] };
    Command::cargo_bin("over")?
        .arg(command)
        .args(operand)
        .args(["--root", "destination"])
        .env_remove("OVER_TARGET")
        .assert()
        .code(2)
        .stderr(contains("unexpected argument '--root'"));
    Ok(())
}

#[rstest]
#[case("--target", "destination")]
#[case("--root", "destination")]
#[case("--overlay", "name")]
fn commit_reads_the_target_root_from_the_checkout_and_rejects_destination_and_overlay_flags(
    #[case] flag: &str,
    #[case] value: &str,
) -> TestResult {
    // The help must not advertise a way to choose the target root or an overlay by flag.
    Command::cargo_bin("over")?
        .args(["commit", "--help"])
        .env_remove("OVER_TARGET")
        .assert()
        .success()
        .stdout(contains("--target").not())
        .stdout(contains("--overlay").not())
        .stdout(contains("--root").not());
    Command::cargo_bin("over")?
        .args(["commit", "file", flag, value])
        .env_remove("OVER_TARGET")
        .assert()
        .code(2)
        .stderr(contains(format!("unexpected argument '{flag}'")));
    Ok(())
}

#[rstest]
#[case::environment(false)]
#[case::explicit_flag(true)]
fn the_getting_started_walkthrough_uses_the_selected_target(
    #[case] explicit_target: bool,
) -> TestResult {
    let temp = TempDir::new()?;
    let source = temp.path().join("source");
    let environment_target = temp.path().join("environment-target");
    let flag_target = temp.path().join("flag-target");
    let target = if explicit_target {
        &flag_target
    } else {
        &environment_target
    };
    fs::create_dir_all(source.join("apps/hello"))?;
    fs::create_dir_all(&environment_target)?;
    fs::create_dir_all(&flag_target)?;
    git2::Repository::init(&source)?;
    fs::write(source.join("over.toml"), "format = 'toml'\n")?;
    fs::write(source.join("apps/hello/over.toml"), "target = '~'\n")?;
    let greeting = source.join("apps/hello/greeting.txt");
    fs::write(&greeting, "Hello from Over!\n")?;
    let command = |verb: &str| -> Result<Command, Box<dyn Error>> {
        let mut command = Command::cargo_bin("over")?;
        command
            .env("OVER_HOME", &source)
            .env("OVER_TARGET", &environment_target)
            .env("XDG_STATE_HOME", temp.path().join("state"))
            .env("XDG_CACHE_HOME", temp.path().join("cache"))
            .args([verb, "apps/hello"]);
        if explicit_target {
            command.arg("--target").arg(&flag_target);
        }
        Ok(command)
    };
    command("apply")?.arg("--dry-run").assert().success();
    assert!(!target.join("greeting.txt").exists());
    command("apply")?.assert().success();
    assert!(target.join("greeting.txt").is_symlink());
    assert_eq!(
        fs::read_to_string(target.join("greeting.txt"))?,
        "Hello from Over!\n"
    );
    command("status")?
        .assert()
        .success()
        .stdout(contains("applied"));
    command("unapply")?.arg("--yes").assert().success();
    assert!(fs::symlink_metadata(target.join("greeting.txt")).is_err());
    assert!(greeting.is_file());
    if explicit_target {
        assert!(!environment_target.join("greeting.txt").exists());
    }
    Ok(())
}

#[cfg(unix)]
#[test]
fn omitting_target_overrides_still_deploys_to_the_detected_home() -> TestResult {
    let source = setup_overlay_repo();
    let home = TempDir::new()?;
    fs::write(source.path().join("dev/over.toml"), "target = '~'\n")?;
    fs::write(source.path().join("dev/file.txt"), "home default")?;
    // A child HOME makes a regression safe even if deployment unexpectedly occurs.
    Command::cargo_bin("over")?
        .env("HOME", home.path())
        .env_remove("OVER_TARGET")
        .env("XDG_STATE_HOME", home.path().join("state"))
        .env("XDG_CACHE_HOME", home.path().join("cache"))
        .arg("--home")
        .arg(source.path())
        .args(["apply", "dev"])
        .assert()
        .success();
    assert_eq!(
        fs::read_to_string(home.path().join("file.txt"))?,
        "home default"
    );
    Ok(())
}

/// Canonicalize a path for comparison against paths reported by libgit2
/// (e.g. via `git2::Repository::workdir()`), stripping Windows' `\\?\`
/// verbatim-path prefix that `Path::canonicalize()` adds but that libgit2
/// never produces. Symlinks are still resolved (needed on macOS, where
/// `/tmp` is a symlink to `/private/tmp`), only the verbatim prefix differs.
fn canonical_for_matching(path: &Path) -> std::io::Result<PathBuf> {
    let canonical = path.canonicalize()?;
    if cfg!(windows) {
        let s = canonical.to_string_lossy();
        Ok(PathBuf::from(s.strip_prefix(r"\\?\").unwrap_or(&s)))
    } else {
        Ok(canonical)
    }
}

fn setup_overlay_repo() -> TempDir {
    let tmp = TempDir::new().unwrap();
    let overlay_dir = tmp.path().join("dev");
    fs::create_dir_all(&overlay_dir).unwrap();
    // minimal overlay marker file expected by pattern()
    fs::write(overlay_dir.join("over.toml"), b"[overlay]\nname='dev'\n").unwrap();
    tmp
}

fn isolated_command(source: &Path, sandbox: &Path) -> Result<Command, Box<dyn Error>> {
    let target = sandbox.join("target");
    fs::create_dir_all(&target)?;
    let mut command = Command::cargo_bin("over")?;
    // Even dry runs inspect deployment ownership, so neither the real target nor XDG state is safe.
    command
        .env("OVER_TARGET", target)
        .env("XDG_CONFIG_HOME", sandbox.join("config"))
        .env("XDG_STATE_HOME", sandbox.join("state"))
        .env("XDG_CACHE_HOME", sandbox.join("cache"))
        .arg("--home")
        .arg(source);
    Ok(command)
}

#[test]
fn doctor_ownership_diagnostics_use_the_requested_target_root() -> TestResult {
    let temp = TempDir::new()?;
    let source = temp.path().join("source");
    let target = temp.path().join("target");
    for name in ["selected", "dependency"] {
        fs::create_dir_all(source.join(name))?;
        fs::write(source.join(name).join("file"), name)?;
    }
    fs::write(
        source.join("selected/over.yaml"),
        "uses: [dependency]\ntarget: '~/shared'",
    )?;
    fs::write(
        source.join("dependency/over.yaml"),
        format!("target: {:?}", target.join("shared").to_string_lossy()),
    )?;
    // The selected overlay is the host, so it should be applied and is checked.
    fs::write(source.join("over.toml"), "host_overlay = 'selected'\n")?;
    Command::cargo_bin("over")?
        .arg("--home")
        .arg(&source)
        .args(["doctor", "--target"])
        .arg(&target)
        .env("XDG_STATE_HOME", temp.path().join("state"))
        .assert()
        .code(1)
        .stdout(contains("selected: ✘ 2 error(s)"))
        // Nothing applied uses the dependency, so only the host overlay is reported.
        .stdout(contains("dependency: ").not());
    Ok(())
}

#[test]
fn runs() -> TestResult {
    let mut cmd = Command::cargo_bin("over")?;
    cmd.assert().success();
    Ok(())
}

#[test]
fn list_overlays() -> TestResult {
    let repo = setup_overlay_repo();
    let mut cmd = Command::cargo_bin("over")?;
    cmd.arg("--home").arg(repo.path());
    cmd.arg("list");
    cmd.assert().success().stdout(contains("dev"));
    Ok(())
}

#[test]
fn show_overlay() -> TestResult {
    let repo = setup_overlay_repo();
    let mut cmd = Command::cargo_bin("over")?;
    cmd.arg("--home").arg(repo.path());
    cmd.args(["show", "dev"]);
    cmd.assert().success().stdout(contains("dev"));
    Ok(())
}

/// `--debug` traces each subcommand's own `"<name> command"` marker to
/// stderr — exercised once per subcommand rather than duplicating the
/// whole command/assert boilerplate per case.
#[rstest]
#[case::list(&["list"], "list command")]
#[case::show(&["show", "dev"], "CLI args")]
fn subcommand_debug_output_logs_command_name(
    #[case] args: &[&str],
    #[case] expected: &str,
) -> TestResult {
    let repo = setup_overlay_repo();
    Command::cargo_bin("over")?
        .arg("--home")
        .arg(repo.path())
        .arg("--debug")
        .args(args)
        .assert()
        .success()
        .stderr(contains(expected.to_string()));
    Ok(())
}

#[test]
fn apply_dry_run_only_reports_nonzero_plan_categories_without_creating_targets() -> TestResult {
    let repo = setup_overlay_repo();
    fs::write(repo.path().join("dev/file"), "managed")?;
    let target = TempDir::new()?;
    let mut cmd = Command::cargo_bin("over")?;
    cmd.arg("--home").arg(repo.path());
    cmd.args(["apply", "dev", "--dry-run", "--target"])
        .arg(target.path());
    let output = cmd.assert().success().get_output().stdout.clone();
    let text = String::from_utf8(output)?;
    let summary = text
        .lines()
        .find(|line| line.starts_with("Plan:"))
        .expect("dry-run plan summary");
    assert!(summary.contains("to create"), "{summary}");
    for category in [
        "conflict(s)",
        "to migrate",
        "migration(s) blocked",
        "to repair",
        "deferred",
        "locked",
    ] {
        assert!(!summary.contains(category), "{summary}");
    }
    assert_eq!(fs::read_dir(target.path())?.count(), 0);
    Ok(())
}

#[rstest]
#[case("toml")]
#[case("yaml")]
#[case("yml")]
fn unknown_keys_warn_once_and_allow_application_and_lint(#[case] extension: &str) -> TestResult {
    let temp = TempDir::new()?;
    let source = temp.path().join("source");
    let target = temp.path().join("target");
    fs::create_dir_all(source.join("selected/config"))?;
    let config = serde_json::json!({
        "target": "~", "mode": "symlink", "extra": {"secret_value_sentinel": 42},
        "install": {"old": "ignored"},
        "rules": [{"path": "config", "mode": "symlink", "target": "~/mapped", "extra_rule": true, "extra_target": 1}],
        "hooks": {"secret_hook_sentinel": {"invalid_payload": true}}
    });
    let descriptor = if extension == "toml" {
        toml::to_string(&config)?
    } else {
        serde_json::to_string(&config)?
    };
    fs::write(
        source.join("selected").join(format!("over.{extension}")),
        descriptor,
    )?;
    fs::write(source.join("selected/config/file"), "deployed")?;
    let output = Command::cargo_bin("over")?
        .arg("--home")
        .arg(&source)
        .args(["apply", "selected", "--target"])
        .arg(&target)
        .arg("--no-prompt")
        .env("XDG_STATE_HOME", temp.path().join("state"))
        .assert()
        .success()
        .get_output()
        .clone();
    assert_eq!(fs::read_to_string(target.join("mapped/file"))?, "deployed");
    let stderr = String::from_utf8(output.stderr)?;
    for key in ["extra", "install", "extra_rule", "extra_target"] {
        assert_eq!(
            stderr.matches(&format!("unknown key `{key}`")).count(),
            1,
            "{stderr}"
        );
    }
    assert!(!stderr.contains("secret_value_sentinel"));
    assert!(!stderr.contains("secret_hook_sentinel"));
    assert!(stderr.contains(&format!("over.{extension}")), "{stderr}");
    Command::cargo_bin("over")?
        .arg("--home")
        .arg(&source)
        .args(["lint", "selected", "--target"])
        .arg(&target)
        .assert()
        .success()
        .stdout(contains("5 warnings found"))
        .stderr(contains("unknown key").not());
    Ok(())
}

#[test]
fn unknown_keys_do_not_hide_invalid_recognized_settings() -> TestResult {
    let temp = TempDir::new()?;
    fs::create_dir_all(temp.path().join("selected"))?;
    fs::write(
        temp.path().join("selected/over.toml"),
        "extra = true\nmode = 'invalid'",
    )?;
    Command::cargo_bin("over")?
        .arg("--home")
        .arg(temp.path())
        .args(["apply", "selected", "--dry-run"])
        .assert()
        .failure()
        .stderr(contains("unknown key `extra`"))
        .stderr(contains("invalid"));
    Command::cargo_bin("over")?
        .arg("--home")
        .arg(temp.path())
        .args(["lint", "selected"])
        .assert()
        .failure()
        .stdout(contains("✘ 1 error, ⚠ 1 warning"));
    Ok(())
}

#[test]
fn apply_without_name_empty_repo_fails() -> TestResult {
    let tmp = TempDir::new()?;
    let mut cmd = Command::cargo_bin("over")?;
    // Fallback tests need a cwd outside any developer repository association.
    cmd.current_dir(tmp.path().parent().unwrap());
    cmd.arg("--home").arg(tmp.path());
    cmd.args(["apply", "--dry-run"]);
    cmd.assert()
        .failure()
        .stderr(contains("cannot infer an overlay"));
    Ok(())
}

/// Host deployment requires a separate opt-in even when machine context exists.
#[rstest::rstest]
#[case(None, false)]
#[case(Some(false), false)]
#[case(Some(true), true)]
fn applying_the_host_without_context_requires_opt_in(
    #[case] enabled: Option<bool>,
    #[case] succeeds: bool,
) -> TestResult {
    let repo = setup_overlay_repo();
    let option = enabled
        .map(|value| format!("\napply.default_to_host = {value}"))
        .unwrap_or_default();
    fs::write(
        repo.path().join("over.toml"),
        format!("host_overlay = 'dev'{option}"),
    )?;
    let sandbox = TempDir::new()?;
    let assertion = isolated_command(repo.path(), sandbox.path())?
        .current_dir(repo.path().parent().unwrap())
        .args(["apply", "--dry-run"])
        .assert();
    if succeeds {
        assertion.success().stdout(contains("dev"));
    } else {
        assertion
            .failure()
            .stderr(contains("apply.default_to_host"));
    }
    Ok(())
}

/// Explicit selection takes precedence over machine context.
#[test]
fn apply_explicit_name_overrides_host_overlay() -> TestResult {
    let repo = setup_overlay_repo();
    fs::write(repo.path().join("over.toml"), b"host_overlay = \"dev\"")?;
    let other = repo.path().join("other");
    fs::create_dir_all(&other)?;
    fs::write(other.join("over.toml"), b"target = \"~\"")?;

    let sandbox = TempDir::new()?;
    isolated_command(repo.path(), sandbox.path())?
        .args(["apply", "other", "--dry-run"])
        .assert()
        .success()
        .stdout(contains("other"));
    Ok(())
}

/// A `host_overlay` naming a nonexistent overlay is a hard error, not
/// a silent fallback to the interactive prompt (#128).
#[test]
fn apply_without_name_misconfigured_host_overlay_fails() -> TestResult {
    let repo = setup_overlay_repo();
    fs::write(
        repo.path().join("over.toml"),
        b"host_overlay = \"does-not-exist\"\napply.default_to_host = true",
    )?;
    Command::cargo_bin("over")?
        .current_dir(repo.path().parent().unwrap())
        .arg("--home")
        .arg(repo.path())
        .args(["apply", "--dry-run"])
        .assert()
        .failure()
        .stderr(contains("host_overlay"));
    Ok(())
}

#[test]
fn add_file_to_overlay_dry_run() -> TestResult {
    let repo = setup_overlay_repo();
    // create a dummy target file that would be added
    let target_file = repo.path().join("sample.txt");
    fs::write(&target_file, b"hello")?;
    let mut cmd = Command::cargo_bin("over")?;
    cmd.arg("--home").arg(repo.path());
    cmd.args([
        "add",
        target_file.to_str().unwrap(),
        "-o",
        "dev",
        "--target",
        repo.path().to_str().unwrap(),
        "--dry-run",
    ]);
    cmd.assert().success();
    Ok(())
}

#[test]
fn add_file_debug_output() -> TestResult {
    let repo = setup_overlay_repo();
    let target_file = repo.path().join("sample.txt");
    fs::write(&target_file, b"hello")?;
    Command::cargo_bin("over")?
        .arg("--home")
        .arg(repo.path())
        .arg("--debug")
        .args([
            "add",
            target_file.to_str().unwrap(),
            "-o",
            "dev",
            "--target",
            repo.path().to_str().unwrap(),
            "--dry-run",
        ])
        .assert()
        .success()
        .stderr(contains("add command"))
        .stderr(contains("repository"))
        .stderr(contains("resolved overlay"));
    Ok(())
}

#[test]
fn add_multiple_files_dry_run() -> TestResult {
    let repo = setup_overlay_repo();
    let file_a = repo.path().join("a.txt");
    let file_b = repo.path().join("b.txt");
    fs::write(&file_a, b"aaa")?;
    fs::write(&file_b, b"bbb")?;
    let mut cmd = Command::cargo_bin("over")?;
    cmd.arg("--home").arg(repo.path());
    cmd.args([
        "add",
        file_a.to_str().unwrap(),
        file_b.to_str().unwrap(),
        "-o",
        "dev",
        "--target",
        repo.path().to_str().unwrap(),
        "--dry-run",
    ]);
    cmd.assert().success();
    Ok(())
}

#[test]
fn add_directory_dry_run() -> TestResult {
    let repo = setup_overlay_repo();
    let dir = repo.path().join("mydir");
    fs::create_dir_all(&dir)?;
    fs::write(dir.join("file.txt"), b"content")?;
    let mut cmd = Command::cargo_bin("over")?;
    cmd.arg("--home").arg(repo.path());
    cmd.args([
        "add",
        dir.to_str().unwrap(),
        "-o",
        "dev",
        "--target",
        repo.path().to_str().unwrap(),
        "--dry-run",
    ]);
    cmd.assert().success();
    Ok(())
}

#[test]
fn add_nonexistent_file_fails() -> TestResult {
    let repo = setup_overlay_repo();
    let mut cmd = Command::cargo_bin("over")?;
    cmd.arg("--home").arg(repo.path());
    cmd.args([
        "add",
        "nonexistent_file_xyz.txt",
        "-o",
        "dev",
        "--target",
        repo.path().to_str().unwrap(),
    ]);
    cmd.assert().failure();
    Ok(())
}

// ── lint integration tests ──────────────────────────────────────────────

#[rstest::rstest]
#[case("['shared']", 0, 0)]
#[case("['hosts/*']", 0, 0)]
#[case("['hosts/[']", 1, 0)]
#[case("['missing']", 1, 0)]
#[case("['optional/*']", 0, 1)]
#[case("['missing', 'hosts/[', 'optional/*']", 2, 1)]
fn lint_root_declarations_agree_in_human_and_json_output(
    #[case] declarations: &str,
    #[case] errors: usize,
    #[case] warnings: usize,
) -> TestResult {
    let source = TempDir::new()?;
    let target = TempDir::new()?;
    for directory in ["shared", "hosts/laptop"] {
        fs::create_dir_all(source.path().join(directory))?;
    }
    // A destination with the declared name must not hide a missing source path.
    fs::create_dir(target.path().join("missing"))?;
    fs::write(
        source.path().join("over.toml"),
        format!("overlays = {declarations}"),
    )?;
    let mut outputs = Vec::new();
    for json in [false, true] {
        let mut command = Command::cargo_bin("over")?;
        command
            .current_dir(target.path())
            .arg("--home")
            .arg(source.path())
            .arg("lint")
            .arg("--target")
            .arg(target.path());
        if json {
            command.arg("--json").env("CLICOLOR_FORCE", "1");
        } else {
            command.env("NO_COLOR", "1");
        }
        let output = command.output()?;
        assert_eq!(output.status.success(), errors == 0, "{output:?}");
        let stdout = String::from_utf8(output.stdout)?;
        assert!(!stdout.contains('\x1b'), "{stdout}");
        outputs.push(stdout);
    }
    let report: serde_json::Value = serde_json::from_str(&outputs[1])?;
    assert_eq!(report["error_count"], errors, "{}", outputs[1]);
    assert_eq!(report["warning_count"], warnings, "{}", outputs[1]);
    let diagnostics = report["diagnostics"].as_array().unwrap();
    assert_eq!(diagnostics.len(), errors + warnings);
    for diagnostic in diagnostics {
        assert_eq!(diagnostic["overlay"], "");
        assert_eq!(diagnostic["file"], "over.toml");
        let severity = diagnostic["severity"].as_str().unwrap();
        let message = diagnostic["message"].as_str().unwrap();
        let hint = diagnostic["hint"].as_str().unwrap();
        assert!(message.contains("overlays["));
        assert!(outputs[0].contains("over.toml"));
        assert!(outputs[0].contains(&format!("{severity}: {}", message.replace('`', ""))));
        assert!(outputs[0].contains(&hint.replace('`', "")));
    }
    Ok(())
}

#[test]
fn lint_clean_overlay() -> TestResult {
    let tmp = TempDir::new()?;
    let ov = tmp.path().join("clean");
    fs::create_dir_all(&ov)?;
    fs::write(ov.join("over.toml"), b"target = \"~\"")?;

    Command::cargo_bin("over")?
        .arg("--home")
        .arg(tmp.path())
        .arg("lint")
        .assert()
        .success()
        .stdout(contains("No issues found"));
    Ok(())
}

#[test]
fn lint_with_warnings_exits_zero() -> TestResult {
    let tmp = TempDir::new()?;
    let ov = tmp.path().join("redundant");
    fs::create_dir_all(&ov)?;
    fs::write(ov.join("over.toml"), b"target = \"~\"\nexclude = []")?;

    Command::cargo_bin("over")?
        .arg("--home")
        .arg(tmp.path())
        .arg("lint")
        .assert()
        .success()
        .stdout(contains("warning"))
        .stdout(contains("1 warning"));
    Ok(())
}

#[test]
fn lint_with_errors_exits_nonzero() -> TestResult {
    let tmp = TempDir::new()?;
    let ov = tmp.path().join("broken");
    fs::create_dir_all(&ov)?;
    fs::write(ov.join("over.toml"), b"this is not valid toml [[[")?;

    Command::cargo_bin("over")?
        .arg("--home")
        .arg(tmp.path())
        .arg("lint")
        .assert()
        .failure()
        .stdout(contains("error"))
        .stdout(contains("1 error"));
    Ok(())
}

#[rstest::rstest]
#[case("target = '~'", 0, 0)]
#[case("exclude = []", 0, 1)]
#[case("uses = ['missing']", 1, 0)]
fn lint_json_reports_counts_and_preserves_exit_status(
    #[case] config: &str,
    #[case] errors: usize,
    #[case] warnings: usize,
) -> TestResult {
    let tmp = TempDir::new()?;
    fs::create_dir_all(tmp.path().join("selected"))?;
    fs::write(tmp.path().join("selected/over.toml"), config)?;
    let output = Command::cargo_bin("over")?
        .arg("--home")
        .arg(tmp.path())
        .args(["lint", "selected", "--json"])
        .env("CLICOLOR_FORCE", "1")
        .output()?;
    assert_eq!(output.status.success(), errors == 0);
    let stdout = String::from_utf8(output.stdout)?;
    assert!(!stdout.contains('\x1b'), "{stdout}");
    assert_eq!(stdout.lines().count(), 1, "{stdout}");
    assert!(stdout.ends_with('\n'));
    let report: serde_json::Value = serde_json::from_str(&stdout)?;
    assert_eq!(report["error_count"], errors);
    assert_eq!(report["warning_count"], warnings);
    let diagnostics = report["diagnostics"].as_array().unwrap();
    assert_eq!(diagnostics.len(), errors + warnings);
    if let Some(diagnostic) = diagnostics.first() {
        assert_eq!(diagnostic["overlay"], "selected");
        assert_eq!(
            diagnostic["severity"],
            if errors > 0 { "error" } else { "warning" }
        );
    }
    if warnings > 0 {
        assert!(
            diagnostics[0]["message"]
                .as_str()
                .unwrap()
                .contains("`exclude`")
        );
    }
    Ok(())
}

#[test]
fn lint_uses_nonexistent_overlay() -> TestResult {
    let tmp = TempDir::new()?;
    let ov = tmp.path().join("badref");
    fs::create_dir_all(&ov)?;
    fs::write(
        ov.join("over.toml"),
        b"target = \"~\"\nuses = [\"nonexistent\"]",
    )?;

    Command::cargo_bin("over")?
        .arg("--home")
        .arg(tmp.path())
        .arg("lint")
        .assert()
        .failure()
        .stdout(contains("error"))
        .stdout(contains("non-existent overlay"));
    Ok(())
}

#[test]
fn lint_cycle_detection() -> TestResult {
    let tmp = TempDir::new()?;
    let a = tmp.path().join("a");
    fs::create_dir_all(&a)?;
    fs::write(a.join("over.toml"), b"target = \"~\"\nuses = [\"b\"]")?;
    let b = tmp.path().join("b");
    fs::create_dir_all(&b)?;
    fs::write(b.join("over.toml"), b"target = \"~\"\nuses = [\"a\"]")?;

    Command::cargo_bin("over")?
        .arg("--home")
        .arg(tmp.path())
        .arg("lint")
        .assert()
        .failure()
        .stdout(contains("cycle detected"));
    Ok(())
}

#[test]
fn named_lint_follows_uses_unless_disabled() -> TestResult {
    let tmp = TempDir::new()?;
    for (name, config) in [
        ("selected", "uses = ['dependency']"),
        ("dependency", "exclude = ['[']"),
        ("unrelated", "exclude = ['[']"),
    ] {
        fs::create_dir_all(tmp.path().join(name))?;
        fs::write(tmp.path().join(name).join("over.toml"), config)?;
    }
    Command::cargo_bin("over")?
        .arg("--home")
        .arg(tmp.path())
        .args(["lint", "selected"])
        .assert()
        .failure()
        .stdout(contains("dependency"))
        .stdout(contains("unrelated").not());
    Command::cargo_bin("over")?
        .arg("--home")
        .arg(tmp.path())
        .args(["lint", "selected", "--no-uses"])
        .assert()
        .success()
        .stdout(contains("No issues found"));
    Command::cargo_bin("over")?
        .arg("--home")
        .arg(tmp.path())
        .args(["lint", "--no-uses"])
        .assert()
        .failure()
        .stdout(contains("unrelated"));
    Command::cargo_bin("over")?
        .arg("--home")
        .arg(tmp.path())
        .args(["lint", "missing"])
        .assert()
        .failure()
        .stderr(contains("not found"));
    Ok(())
}

#[test]
fn lint_groups_transitive_dependency_warnings_under_alphabetical_headings() -> TestResult {
    let tmp = TempDir::new()?;
    for (name, config) in [
        ("alpha", "uses = ['middle']"),
        ("middle", "uses = ['zulu']"),
        ("zulu", "exclude = ['[']"),
    ] {
        fs::create_dir_all(tmp.path().join(name))?;
        fs::write(tmp.path().join(name).join("over.toml"), config)?;
    }
    let output = Command::cargo_bin("over")?
        .arg("--home")
        .arg(tmp.path())
        .args(["lint", "alpha"])
        .assert()
        .failure()
        .get_output()
        .clone();
    assert!(output.stderr.is_empty());
    let stdout = String::from_utf8(output.stdout)?;
    assert!(stdout.contains("✘ 1 error, ⚠ 2 warnings found"), "{stdout}");
    let headings: Vec<_> = stdout
        .lines()
        .filter(|line| ["alpha", "middle", "zulu"].contains(line))
        .collect();
    assert_eq!(headings, ["alpha", "middle", "zulu"]);
    for name in ["alpha", "middle"] {
        assert!(
            stdout.contains(&format!("{name}\n  ⚠ warning: depends on overlay zulu")),
            "{stdout}"
        );
    }
    assert!(stdout.contains("zulu\n  ✘ error:"), "{stdout}");
    assert!(
        stdout.contains("    ⤷ fix the errors in zulu first"),
        "{stdout}"
    );
    Command::cargo_bin("over")?
        .arg("--home")
        .arg(tmp.path())
        .args(["lint", "alpha", "--no-uses"])
        .assert()
        .success()
        .stdout(contains("No issues found"));
    Ok(())
}

// ── doctor integration tests (#149) ──────────────────────────────────────

#[test]
fn doctor_clean_repository_reports_no_issues() -> TestResult {
    let tmp = TempDir::new()?;
    let root = tmp.path().join("root");
    fs::create_dir_all(&root)?;
    let ov = tmp.path().join("clean");
    fs::create_dir_all(&ov)?;
    fs::write(ov.join("over.toml"), b"target = \"~\"")?;

    let xdg_state_home = TempDir::new()?;
    Command::cargo_bin("over")?
        .arg("--home")
        .arg(tmp.path())
        .args(["doctor", "--target"])
        .arg(&root)
        .env("XDG_STATE_HOME", xdg_state_home.path())
        .assert()
        .success()
        .stdout(contains("No issues found"));
    Ok(())
}

#[test]
fn doctor_reports_lint_errors_and_exits_nonzero() -> TestResult {
    let tmp = TempDir::new()?;
    let root = tmp.path().join("root");
    fs::create_dir_all(&root)?;
    let ov = tmp.path().join("broken");
    fs::create_dir_all(&ov)?;
    fs::write(ov.join("over.toml"), b"this is not valid toml [[[")?;

    let xdg_state_home = TempDir::new()?;
    Command::cargo_bin("over")?
        .arg("--home")
        .arg(tmp.path())
        .args(["doctor", "--target"])
        .arg(&root)
        .env("XDG_STATE_HOME", xdg_state_home.path())
        .assert()
        .failure()
        .stdout(contains("error"))
        .stderr(contains("skipping badly formatted overlay").not());
    Ok(())
}

#[test]
fn doctor_summarizes_lint_and_runtime_health_without_duplicate_diagnostics() -> TestResult {
    let tmp = TempDir::new()?;
    let source = tmp.path().join("source");
    let target = tmp.path().join("target");
    fs::create_dir_all(&target)?;
    for name in ["alpha", "beta"] {
        let overlay = source.join(name);
        fs::create_dir_all(&overlay)?;
        fs::write(
            overlay.join("over.toml"),
            format!("target = '~/{}'\ntargt = 'typo'\n", name),
        )?;
    }
    let run = |verb: &str| -> Result<std::process::Output, Box<dyn Error>> {
        let assertion = Command::cargo_bin("over")?
            .arg("--home")
            .arg(&source)
            .args([verb, "--target"])
            .arg(&target)
            .env("NO_COLOR", "1")
            .env("XDG_STATE_HOME", tmp.path().join("state"))
            .assert()
            .success()
            .stderr(contains("unknown key").not());
        Ok(assertion.get_output().clone())
    };
    let lint = String::from_utf8(run("lint")?.stdout)?;
    let doctor = String::from_utf8(run("doctor")?.stdout)?;
    assert_eq!(lint.matches("unknown key").count(), 2);
    assert!(!doctor.contains("unknown key"));
    assert!(doctor.contains("Overlay health"));
    assert!(doctor.contains("alpha: ⚠ 2 warning(s)"));
    assert!(doctor.contains("beta: ⚠ 2 warning(s)"));
    assert!(!doctor.contains("over status"));
    assert!(doctor.contains("4 warnings found"));
    Ok(())
}

#[rstest]
#[case::invalid_root(
    "this is not valid toml [[[",
    "ignoring unreadable repository root config"
)]
#[case::invalid_declaration("overlays = ['hosts/[']", "invalid overlays declaration pattern")]
fn doctor_keeps_discovery_errors_in_the_configuration_section(
    #[case] descriptor: &str,
    #[case] runtime_warning: &str,
) -> TestResult {
    let tmp = TempDir::new()?;
    let source = tmp.path().join("source");
    let target = tmp.path().join("target");
    fs::create_dir_all(source.join("child"))?;
    fs::create_dir_all(&target)?;
    fs::write(source.join("over.toml"), descriptor)?;
    fs::write(source.join("child/over.toml"), "target = '~'\n")?;
    Command::cargo_bin("over")?
        .arg("--home")
        .arg(&source)
        .args(["doctor", "--target"])
        .arg(&target)
        .env("XDG_STATE_HOME", tmp.path().join("state"))
        .assert()
        .failure()
        .stdout(contains("Overlay health"))
        .stdout(contains("✘ 1 error(s)"))
        .stderr(contains(runtime_warning).not())
        .stderr(contains("skipping badly formatted overlay").not());
    Ok(())
}

#[test]
fn doctor_does_not_require_exclusions_before_artifacts_exist() -> TestResult {
    let tmp = TempDir::new()?;
    let source = tmp.path().join("source");
    let overlay = source.join("dotfiles");
    let target = tmp.path().join("target");
    fs::create_dir_all(&overlay)?;
    fs::write(overlay.join("over.toml"), "target = '~'\n")?;
    fs::write(overlay.join("file.txt"), "content")?;
    let repo = git2::Repository::init(&target)?;
    let exclude = repo.path().join("info/exclude");
    let before = fs::read(&exclude)?;
    Command::cargo_bin("over")?
        .arg("--home")
        .arg(&source)
        .args(["doctor", "--target"])
        .arg(&target)
        .env("XDG_STATE_HOME", tmp.path().join("state"))
        .assert()
        .success()
        .stdout(contains("Overlay health"))
        .stdout(contains("exclude missing").not());
    Command::cargo_bin("over")?
        .arg("--home")
        .arg(&source)
        .args(["status", "dotfiles", "--target"])
        .arg(&target)
        .env("XDG_STATE_HOME", tmp.path().join("state"))
        .assert()
        .stdout(contains("exclude missing").not());
    assert_eq!(fs::read(&exclude)?, before);
    fs::write(target.join("file.txt"), "content")?;
    Command::cargo_bin("over")?
        .arg("--home")
        .arg(&source)
        .args(["doctor", "--target"])
        .arg(&target)
        .env("XDG_STATE_HOME", tmp.path().join("state"))
        .assert()
        .success()
        // A foreign file in the way does not show the overlay was applied.
        .stdout(contains("dotfiles: ").not());
    assert_eq!(fs::read(&exclude)?, before);
    Ok(())
}

#[test]
fn doctor_reports_malformed_exclude_block_and_exits_nonzero() -> TestResult {
    let tmp = TempDir::new()?;
    let canonical_tmp = canonical_for_matching(tmp.path())?;
    let root = TempDir::new()?;
    let target = canonical_for_matching(root.path())?;
    git2::Repository::init(&target)?;

    let ov = canonical_tmp.join("dotfiles");
    fs::create_dir_all(&ov)?;
    fs::write(ov.join("over.toml"), b"target = \"~\"")?;
    fs::write(ov.join("file.txt"), b"content")?;

    let exclude_path = target.join(".git/info/exclude");
    fs::create_dir_all(exclude_path.parent().unwrap())?;
    fs::write(&exclude_path, b"# >>> over: exclude:dotfiles >>>\n/stray\n")?;

    let xdg_state_home = TempDir::new()?;
    Command::cargo_bin("over")?
        .arg("--home")
        .arg(&canonical_tmp)
        .args(["doctor", "--target"])
        .arg(&target)
        .env("XDG_STATE_HOME", xdg_state_home.path())
        .assert()
        .failure()
        .stdout(contains("dotfiles: ✘ 1 error(s)"));

    // Detection-only without `--fix`: the malformed block must survive
    // byte-for-byte.
    assert_eq!(
        fs::read_to_string(&exclude_path)?,
        "# >>> over: exclude:dotfiles >>>\n/stray\n"
    );
    Ok(())
}

#[rstest]
#[case::unapplied(false)]
#[case::existing(true)]
fn doctor_fix_repairs_malformed_blocks_without_excluding_absent_artifacts(
    #[case] existing: bool,
) -> TestResult {
    let tmp = TempDir::new()?;
    let canonical_tmp = canonical_for_matching(tmp.path())?;
    let root = TempDir::new()?;
    let target = canonical_for_matching(root.path())?;
    git2::Repository::init(&target)?;

    let ov = canonical_tmp.join("dotfiles");
    fs::create_dir_all(&ov)?;
    fs::write(ov.join("over.toml"), b"target = \"~\"")?;
    fs::write(ov.join("file.txt"), b"content")?;
    if existing {
        symlink::symlink_file(ov.join("file.txt"), target.join("file.txt"))?;
    }

    let exclude_path = target.join(".git/info/exclude");
    fs::create_dir_all(exclude_path.parent().unwrap())?;
    fs::write(&exclude_path, b"# >>> over: exclude:dotfiles >>>\n/stray\n")?;

    let xdg_state_home = TempDir::new()?;
    Command::cargo_bin("over")?
        .arg("--home")
        .arg(&canonical_tmp)
        .args(["doctor", "--target"])
        .arg(&target)
        .arg("--fix")
        .env("XDG_STATE_HOME", xdg_state_home.path())
        .assert()
        .success()
        .stdout(contains("repaired malformed"));

    let content = fs::read_to_string(&exclude_path)?;
    assert_eq!(
        content.contains("# >>> over: exclude:dotfiles >>>"),
        existing
    );
    assert_eq!(
        content.contains("# <<< over: exclude:dotfiles <<<"),
        existing
    );
    assert_eq!(content.contains("/file.txt"), existing);
    Ok(())
}

#[test]
fn doctor_fix_never_touches_a_merely_modified_block() -> TestResult {
    let tmp = TempDir::new()?;
    let canonical_tmp = canonical_for_matching(tmp.path())?;
    let root = TempDir::new()?;
    let target = canonical_for_matching(root.path())?;
    git2::Repository::init(&target)?;

    let ov = canonical_tmp.join("dotfiles");
    fs::create_dir_all(&ov)?;
    fs::write(ov.join("over.toml"), b"target = \"~\"")?;
    fs::write(ov.join("file.txt"), b"content")?;
    symlink::symlink_file(ov.join("file.txt"), target.join("file.txt"))?;

    let exclude_path = target.join(".git/info/exclude");
    fs::create_dir_all(exclude_path.parent().unwrap())?;
    // Well-formed markers, but hand-edited content — `Modified`, not
    // `Malformed`, so `--fix` must leave it completely alone.
    let hand_edited =
        "# >>> over: exclude:dotfiles >>>\n/something-else\n# <<< over: exclude:dotfiles <<<\n";
    fs::write(&exclude_path, hand_edited)?;

    let xdg_state_home = TempDir::new()?;
    Command::cargo_bin("over")?
        .arg("--home")
        .arg(&canonical_tmp)
        .args(["doctor", "--target"])
        .arg(&target)
        .arg("--fix")
        .env("XDG_STATE_HOME", xdg_state_home.path())
        .assert()
        .success(); // `Modified` is only a `Warning`, never an `Error`.

    assert_eq!(fs::read_to_string(&exclude_path)?, hand_edited);
    Ok(())
}

#[test]
fn doctor_reports_a_stale_virtual_checkout_record() -> TestResult {
    let tmp = TempDir::new()?;
    let root = tmp.path().join("root");
    fs::create_dir_all(&root)?;
    let missing_target = root.join("nonexistent");

    // Use the on-disk contract: virtual-checkout bookkeeping is intentionally private.
    let envelope = toml::toml! {
        version = 4
        [state.checkouts]
    };
    let mut envelope = toml::Value::Table(envelope);
    envelope["state"]["checkouts"]
        .as_table_mut()
        .unwrap()
        .insert(
            missing_target.to_string_lossy().to_string(),
            toml::Value::Table(toml::toml! {
                overlay = "dotfiles"
                managed_path = ""
                base_oid = "deadbeef"
                created_at = 0
            }),
        );

    let xdg_state_home = TempDir::new()?;
    let over_state_dir = xdg_state_home.path().join("over");
    fs::create_dir_all(&over_state_dir)?;
    fs::write(
        over_state_dir.join("virtual_checkout.toml"),
        toml::to_string(&envelope)?,
    )?;

    Command::cargo_bin("over")?
        .arg("--home")
        .arg(tmp.path())
        .args(["doctor", "--target"])
        .arg(&root)
        .env("XDG_STATE_HOME", xdg_state_home.path())
        .assert()
        .success()
        .stdout(contains("stale virtual checkout record"));
    Ok(())
}

#[rstest::rstest]
#[case("version = 999999\n[state]\n")]
#[case("not valid TOML [")]
#[case(
    "version = 1\n[state.checkouts.\"/nonexistent/target\"]\noverlay = 'gone'\nrepo_key = '.'\n"
)]
fn doctor_ignores_obsolete_sync_history_without_changing_it(#[case] content: &str) -> TestResult {
    let repo = setup_overlay_repo();
    let root = TempDir::new()?;
    let xdg = TempDir::new()?;
    let state_dir = xdg.path().join("over");
    fs::create_dir_all(&state_dir)?;
    let history = state_dir.join("sync.toml");
    fs::write(&history, content)?;

    Command::cargo_bin("over")?
        .arg("--home")
        .arg(repo.path())
        .args(["doctor", "--target"])
        .arg(root.path())
        .env("XDG_STATE_HOME", xdg.path())
        .assert()
        .success()
        .stdout(contains("sync state").not())
        .stdout(contains("stale sync record").not());
    assert_eq!(fs::read_to_string(history)?, content);
    assert!(!state_dir.join("sync.toml.lock").exists());
    Ok(())
}

#[rstest::rstest]
#[case("version = 999999\n[state]\n")]
#[case("not valid TOML [")]
fn doctor_reports_corrupt_virtual_checkout_state_without_changing_it(
    #[case] content: &str,
) -> TestResult {
    let repo = setup_overlay_repo();
    let root = TempDir::new()?;
    let xdg = TempDir::new()?;
    let state_dir = xdg.path().join("over");
    fs::create_dir_all(&state_dir)?;
    let state = state_dir.join("virtual_checkout.toml");
    fs::write(&state, content)?;

    Command::cargo_bin("over")?
        .arg("--home")
        .arg(repo.path())
        .args(["doctor", "--target"])
        .arg(root.path())
        .env("XDG_STATE_HOME", xdg.path())
        .assert()
        .failure()
        .stdout(contains("failed to read virtual checkout state"));
    assert_eq!(fs::read_to_string(state)?, content);
    Ok(())
}

// ── status integration tests ─────────────────────────────────────────────

#[test]
fn status_reports_missing_before_apply() -> TestResult {
    let repo = setup_overlay_repo();
    fs::write(repo.path().join("dev/file.txt"), b"content")?;
    let root = TempDir::new()?;
    Command::cargo_bin("over")?
        .arg("--home")
        .arg(repo.path())
        .args(["status", "dev", "--target"])
        .arg(root.path())
        .assert()
        .success()
        .stdout(contains("1 missing"))
        .stdout(contains("Configuration:"))
        .stdout(contains("source:"));
    Ok(())
}

#[test]
fn status_reports_applied_after_apply() -> TestResult {
    let repo = setup_overlay_repo();
    fs::write(repo.path().join("dev").join("file.txt"), b"content")?;
    let root = TempDir::new()?;

    Command::cargo_bin("over")?
        .arg("--home")
        .arg(repo.path())
        .args(["apply", "dev", "--target"])
        .arg(root.path())
        .arg("--force")
        .assert()
        .success();

    Command::cargo_bin("over")?
        .arg("--home")
        .arg(repo.path())
        .args(["status", "dev", "--target"])
        .arg(root.path())
        .assert()
        .success()
        .stdout(contains("applied"));
    Ok(())
}

#[test]
fn status_reports_conflict_for_existing_file() -> TestResult {
    let repo = setup_overlay_repo();
    fs::write(repo.path().join("dev").join("file.txt"), b"overlay")?;
    let root = TempDir::new()?;
    fs::write(root.path().join("file.txt"), b"existing")?;

    Command::cargo_bin("over")?
        .arg("--home")
        .arg(repo.path())
        .args(["status", "dev", "--target"])
        .arg(root.path())
        .assert()
        .success()
        .stdout(contains("conflict"));
    Ok(())
}

#[rstest]
#[case::status("status")]
#[case::diff("diff")]
#[case::sync("sync")]
fn a_host_overlay_naming_no_overlay_is_an_error(#[case] command: &str) -> TestResult {
    let xdg_state_home = TempDir::new()?;
    let repo = setup_overlay_repo();
    fs::write(
        repo.path().join("over.toml"),
        b"host_overlay = \"does-not-exist\"",
    )?;

    Command::cargo_bin("over")?
        .current_dir(repo.path().parent().unwrap())
        .arg("--home")
        .arg(repo.path())
        .arg(command)
        .env("XDG_STATE_HOME", xdg_state_home.path())
        .assert()
        .failure();
    Ok(())
}

#[test]
fn status_unknown_overlay_fails() -> TestResult {
    let tmp = TempDir::new()?;
    Command::cargo_bin("over")?
        .arg("--home")
        .arg(tmp.path())
        .args(["status", "does-not-exist"])
        .assert()
        .code(1)
        .stdout("")
        .stderr(contains("does-not-exist"));
    Ok(())
}

#[test]
fn status_empty_repository_reports_no_overlays() -> TestResult {
    let tmp = TempDir::new()?;
    Command::cargo_bin("over")?
        .current_dir(tmp.path().parent().unwrap())
        .arg("--home")
        .arg(tmp.path())
        .arg("status")
        .assert()
        .success()
        .stdout(contains("No overlays found"));
    Ok(())
}

/// A configured `host_overlay` narrows an omitted `NAME` to
/// just that overlay instead of reporting on every overlay.
#[test]
fn status_without_name_narrows_to_configured_host_overlay() -> TestResult {
    let repo = setup_overlay_repo();
    fs::write(repo.path().join("over.toml"), b"host_overlay = \"dev\"")?;
    let other = repo.path().join("other");
    fs::create_dir_all(&other)?;
    fs::write(other.join("over.toml"), b"target = \"~\"")?;
    let root = TempDir::new()?;

    Command::cargo_bin("over")?
        .current_dir(repo.path().parent().unwrap())
        .arg("--home")
        .arg(repo.path())
        .args(["status", "--target"])
        .arg(root.path())
        .assert()
        .success()
        .stdout(contains("dev"))
        .stdout(contains("other").not());
    Ok(())
}

/// `--all` recovers "every overlay" even with a `host_overlay`
/// configured (#128).
#[test]
fn status_all_flag_overrides_configured_host_overlay() -> TestResult {
    let repo = setup_overlay_repo();
    fs::write(repo.path().join("over.toml"), b"host_overlay = \"dev\"")?;
    let other = repo.path().join("other");
    fs::create_dir_all(&other)?;
    fs::write(other.join("over.toml"), b"target = \"~\"")?;
    let root = TempDir::new()?;

    Command::cargo_bin("over")?
        .arg("--home")
        .arg(repo.path())
        .args(["status", "--all", "--target"])
        .arg(root.path())
        .assert()
        .success()
        .stdout(contains("dev"))
        .stdout(contains("other"));
    Ok(())
}

// ── diff integration tests ───────────────────────────────────────────────

#[test]
fn diff_reports_missing_before_apply() -> TestResult {
    let repo = setup_overlay_repo();
    // A real file not yet linked anywhere — the overlay's own root
    // directory already exists (it *is* `root`, the default target),
    // so only this file entry should be reported missing.
    fs::write(repo.path().join("dev").join("file.txt"), b"content")?;
    let root = TempDir::new()?;
    Command::cargo_bin("over")?
        .arg("--home")
        .arg(repo.path())
        .args(["diff", "dev", "--target"])
        .arg(root.path())
        .assert()
        .success()
        .stdout("")
        .stderr(contains("missing symlink"));
    Ok(())
}

#[test]
fn diff_keeps_patch_output_empty_for_a_non_git_source_after_apply() -> TestResult {
    let repo = setup_overlay_repo();
    fs::write(repo.path().join("dev").join("file.txt"), b"content")?;
    let root = TempDir::new()?;

    Command::cargo_bin("over")?
        .arg("--home")
        .arg(repo.path())
        .args(["apply", "dev", "--target"])
        .arg(root.path())
        .arg("--force")
        .assert()
        .success();

    Command::cargo_bin("over")?
        .arg("--home")
        .arg(repo.path())
        .args(["diff", "dev", "--target"])
        .arg(root.path())
        .assert()
        .success()
        .stdout("")
        .stderr(contains("no Git repository"))
        .stderr(contains("missing symlink").not());
    Ok(())
}

#[test]
fn diff_reports_an_existing_file_as_a_link_problem_without_a_content_patch() -> TestResult {
    let repo = setup_overlay_repo();
    fs::write(repo.path().join("dev").join("file.txt"), b"overlay content")?;
    let root = TempDir::new()?;
    fs::write(root.path().join("file.txt"), b"existing content")?;

    Command::cargo_bin("over")?
        .arg("--home")
        .arg(repo.path())
        .args(["diff", "dev", "--target"])
        .arg(root.path())
        .assert()
        .success()
        .stdout("")
        .stderr(contains("expected symlink, found a file"));
    Ok(())
}

/// `status`/`diff`/`unapply` all log the same `"CLI args"` marker under
/// `--debug` for an overlay-plus-root invocation — one parametrized test
/// instead of three copies of the same command/assert boilerplate.
#[rstest]
#[case::status("status")]
#[case::diff("diff")]
#[case::unapply("unapply")]
fn overlay_root_subcommand_debug_output_logs_cli_args(#[case] subcommand: &str) -> TestResult {
    let repo = setup_overlay_repo();
    let root = TempDir::new()?;
    let mut command = Command::cargo_bin("over")?;
    command
        .arg("--home")
        .arg(repo.path())
        .arg("--debug")
        .args([subcommand, "dev", "--target"])
        .arg(root.path());
    if subcommand == "unapply" {
        command.arg("--yes");
    }
    command.assert().success().stderr(contains("CLI args"));
    Ok(())
}

#[rstest]
#[case::diff("diff")]
#[case::show("show")]
#[case::unapply("unapply")]
fn an_unknown_overlay_is_an_error(#[case] command: &str) -> TestResult {
    let tmp = TempDir::new()?;
    Command::cargo_bin("over")?
        .arg("--home")
        .arg(tmp.path())
        .args([command, "does-not-exist"])
        .assert()
        .failure();
    Ok(())
}

#[test]
fn diff_empty_repository_reports_no_overlays() -> TestResult {
    let tmp = TempDir::new()?;
    Command::cargo_bin("over")?
        .current_dir(tmp.path().parent().unwrap())
        .arg("--home")
        .arg(tmp.path())
        .arg("diff")
        .assert()
        .success()
        .stderr(contains("No overlays found"));
    Ok(())
}

/// A configured `host_overlay` narrows an omitted `NAME` to
/// just that overlay instead of reporting on every overlay.
#[test]
fn diff_without_name_narrows_to_configured_host_overlay() -> TestResult {
    let repo = setup_overlay_repo();
    fs::write(repo.path().join("over.toml"), b"host_overlay = \"dev\"")?;
    let other = repo.path().join("other");
    fs::create_dir_all(&other)?;
    fs::write(other.join("over.toml"), b"target = \"~\"")?;
    let root = TempDir::new()?;

    Command::cargo_bin("over")?
        .current_dir(repo.path().parent().unwrap())
        .arg("--home")
        .arg(repo.path())
        .args(["diff", "--target"])
        .arg(root.path())
        .assert()
        .success()
        .stderr(contains("dev"))
        .stderr(contains("other").not());
    Ok(())
}

/// `--all` recovers "every overlay" even with a `host_overlay`
/// configured (#128).
#[test]
fn diff_all_flag_overrides_configured_host_overlay() -> TestResult {
    let repo = setup_overlay_repo();
    fs::write(repo.path().join("over.toml"), b"host_overlay = \"dev\"")?;
    let other = repo.path().join("other");
    fs::create_dir_all(&other)?;
    fs::write(other.join("over.toml"), b"target = \"~\"")?;
    let root = TempDir::new()?;

    Command::cargo_bin("over")?
        .arg("--home")
        .arg(repo.path())
        .args(["diff", "--all", "--target"])
        .arg(root.path())
        .assert()
        .success()
        .stderr(contains("dev"))
        .stderr(contains("other"));
    Ok(())
}

// ── sync integration tests ────────────────────────────────────────────────

fn git(dir: &Path, args: &[&str]) {
    let status = std::process::Command::new("git")
        .args(args)
        .current_dir(dir)
        .status()
        .expect("failed to run git");
    assert!(status.success(), "git {args:?} failed in {}", dir.display());
}

/// A local "origin" repository with one commit — good enough for git2's
/// local transport to clone/fetch/push against.
fn setup_git_origin(path: &Path) {
    fs::create_dir_all(path).unwrap();
    git(path, &["init"]);
    git(
        path,
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.com",
            // Force off: an ambient `commit.gpgsign=true` + interactive
            // signing agent (1Password SSH, locked GPG) would otherwise
            // hang/fail this fixture commit for reasons unrelated to the
            // test itself.
            "-c",
            "commit.gpgsign=false",
            "commit",
            "--allow-empty",
            "-m",
            "init",
        ],
    );
}

/// A `gitsync`-style overlay whose *root* content is cloned from `origin`
/// (the `over sync` bidirectional sync surface — see ADR-014).
fn setup_git_overlay(home: &Path, name: &str, origin: &Path) {
    let ov = home.join(name);
    fs::create_dir_all(&ov).unwrap();
    let origin_str = origin.to_string_lossy().replace('\\', "\\\\");
    fs::write(
        ov.join("over.toml"),
        format!("target = \"~\"\ngit = \"{origin_str}\"\n"),
    )
    .unwrap();
}

#[test]
fn sync_unknown_overlay_fails() -> TestResult {
    let xdg_state_home = TempDir::new()?;
    let tmp = TempDir::new()?;
    Command::cargo_bin("over")?
        .arg("--home")
        .arg(tmp.path())
        .args(["sync", "does-not-exist"])
        .env("XDG_STATE_HOME", xdg_state_home.path())
        .assert()
        .failure();
    Ok(())
}

#[test]
fn sync_empty_repository_reports_no_overlays() -> TestResult {
    let xdg_state_home = TempDir::new()?;
    let tmp = TempDir::new()?;
    Command::cargo_bin("over")?
        .current_dir(tmp.path().parent().unwrap())
        .arg("--home")
        .arg(tmp.path())
        .args(["sync", "--all"])
        .env("XDG_STATE_HOME", xdg_state_home.path())
        .assert()
        .success()
        .stdout(contains("No overlays found"));
    Ok(())
}

/// Machine context alone cannot authorize synchronization.
#[test]
fn sync_without_context_rejects_the_configured_host_overlay() -> TestResult {
    let xdg_state_home = TempDir::new()?;
    let repo = setup_overlay_repo();
    fs::write(
        repo.path().join("over.toml"),
        b"host_overlay = \"dev\"\napply.default_to_host = true",
    )?;
    let other = repo.path().join("other");
    fs::create_dir_all(&other)?;
    fs::write(other.join("over.toml"), b"target = \"~\"")?;
    let root = TempDir::new()?;

    Command::cargo_bin("over")?
        .current_dir(repo.path().parent().unwrap())
        .arg("--home")
        .arg(repo.path())
        .args(["sync", "--verbose", "--target"])
        .arg(root.path())
        .env("XDG_STATE_HOME", xdg_state_home.path())
        .assert()
        .failure()
        .stderr(contains("over sync --all"));
    Ok(())
}

/// `--all` explicitly selects "every overlay" even with a `host_overlay`
/// configured (#128).
#[test]
fn sync_all_flag_overrides_configured_host_overlay() -> TestResult {
    let xdg_state_home = TempDir::new()?;
    let repo = setup_overlay_repo();
    fs::write(repo.path().join("over.toml"), b"host_overlay = \"dev\"")?;
    let other = repo.path().join("other");
    fs::create_dir_all(&other)?;
    fs::write(other.join("over.toml"), b"target = \"~\"")?;
    let root = TempDir::new()?;

    Command::cargo_bin("over")?
        .arg("--home")
        .arg(repo.path())
        .args(["sync", "--all", "--verbose", "--target"])
        .arg(root.path())
        .env("XDG_STATE_HOME", xdg_state_home.path())
        .assert()
        .success()
        .stdout(contains("dev"))
        .stdout(contains("other"));
    Ok(())
}

#[test]
fn sync_overlay_without_git_entry_succeeds_quietly() -> TestResult {
    let xdg_state_home = TempDir::new()?;
    let repo = setup_overlay_repo();
    let root = TempDir::new()?;
    Command::cargo_bin("over")?
        .arg("--home")
        .arg(repo.path())
        .args(["sync", "dev", "--target"])
        .arg(root.path())
        .env("XDG_STATE_HOME", xdg_state_home.path())
        .assert()
        .success();
    Ok(())
}

#[test]
fn sync_leaves_a_declared_checkout_unchanged_after_apply() -> TestResult {
    let xdg_state_home = TempDir::new()?;
    let tmp = TempDir::new()?;
    let canonical_tmp = canonical_for_matching(tmp.path())?;
    let origin = canonical_tmp.join("origin");
    setup_git_origin(&origin);
    setup_git_overlay(&canonical_tmp, "gitsync", &origin);

    let root = TempDir::new()?;
    Command::cargo_bin("over")?
        .arg("--home")
        .arg(&canonical_tmp)
        .args(["apply", "gitsync", "--target"])
        .arg(root.path())
        .arg("--force")
        .env("XDG_STATE_HOME", xdg_state_home.path())
        .assert()
        .success();

    Command::cargo_bin("over")?
        .arg("--home")
        .arg(&canonical_tmp)
        .args(["sync", "gitsync", "--target"])
        .arg(root.path())
        .env("XDG_STATE_HOME", xdg_state_home.path())
        .assert()
        .success();
    Ok(())
}

#[test]
fn sync_does_not_fetch_or_refresh_a_declared_checkout() -> TestResult {
    let xdg_state_home = TempDir::new()?;
    let tmp = TempDir::new()?;
    let canonical_tmp = canonical_for_matching(tmp.path())?;
    let origin = canonical_tmp.join("origin");
    setup_git_origin(&origin);
    setup_git_overlay(&canonical_tmp, "gitsync2", &origin);

    let root = TempDir::new()?;
    Command::cargo_bin("over")?
        .arg("--home")
        .arg(&canonical_tmp)
        .args(["apply", "gitsync2", "--target"])
        .arg(root.path())
        .arg("--force")
        .env("XDG_STATE_HOME", xdg_state_home.path())
        .assert()
        .success();

    // Advance "upstream" after the initial clone.
    fs::write(origin.join("new.txt"), b"new")?;
    git(&origin, &["add", "new.txt"]);
    git(
        &origin,
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.com",
            // See setup_git_origin: avoid inheriting ambient signing config.
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-m",
            "advance",
        ],
    );

    Command::cargo_bin("over")?
        .arg("--home")
        .arg(&canonical_tmp)
        .args(["sync", "gitsync2", "--target"])
        .arg(root.path())
        .env("XDG_STATE_HOME", xdg_state_home.path())
        .assert()
        .success();

    assert!(!root.path().join("new.txt").exists());
    Ok(())
}

#[test]
fn sync_leaves_dirty_declared_checkouts_to_the_user() -> TestResult {
    let xdg_state_home = TempDir::new()?;
    let tmp = TempDir::new()?;
    let canonical_tmp = canonical_for_matching(tmp.path())?;
    let origin = canonical_tmp.join("origin");
    setup_git_origin(&origin);
    setup_git_overlay(&canonical_tmp, "gitsync3", &origin);

    let root = TempDir::new()?;
    Command::cargo_bin("over")?
        .arg("--home")
        .arg(&canonical_tmp)
        .args(["apply", "gitsync3", "--target"])
        .arg(root.path())
        .arg("--force")
        .env("XDG_STATE_HOME", xdg_state_home.path())
        .assert()
        .success();

    fs::write(root.path().join("dirty.txt"), b"uncommitted")?;

    Command::cargo_bin("over")?
        .arg("--home")
        .arg(&canonical_tmp)
        .args(["sync", "gitsync3", "--target"])
        .arg(root.path())
        .env("XDG_STATE_HOME", xdg_state_home.path())
        .assert()
        .success();

    // Untouched: the dirty file is still there, nothing was reverted/merged.
    assert!(root.path().join("dirty.txt").exists());
    Ok(())
}

#[test]
fn sync_dry_run_reports_without_mutating() -> TestResult {
    let xdg_state_home = TempDir::new()?;
    let tmp = TempDir::new()?;
    let canonical_tmp = canonical_for_matching(tmp.path())?;
    let origin = canonical_tmp.join("origin");
    setup_git_origin(&origin);
    setup_git_overlay(&canonical_tmp, "gitsync4", &origin);

    let root = TempDir::new()?;
    Command::cargo_bin("over")?
        .arg("--home")
        .arg(&canonical_tmp)
        .args(["apply", "gitsync4", "--target"])
        .arg(root.path())
        .arg("--force")
        .env("XDG_STATE_HOME", xdg_state_home.path())
        .assert()
        .success();

    Command::cargo_bin("over")?
        .arg("--home")
        .arg(&canonical_tmp)
        .args(["sync", "gitsync4", "--target"])
        .arg(root.path())
        .arg("--dry-run")
        .env("XDG_STATE_HOME", xdg_state_home.path())
        .assert()
        .success();
    Ok(())
}

// ── legacy symlink-only installation migration integration tests (#130) ───
//
// A legacy `over` install predates rules/checkout entirely: every file
// recursed and symlinked individually (ADR-006's original default), no
// `.git`, and — the scenario this issue is about — zero `$XDG_STATE_HOME`
// tracking of any kind. `Overlay::apply_inner` clones git repositories
// *before* `Plan::build` ever classifies anything (see
// `actions::git::EnsureGitRepository::execute`'s `remove_legacy_materialization`,
// #130), so this exercises the real `over apply` path end to end, not just
// `over status`/`--dry-run` previews.

#[test]
#[cfg(unix)]
fn legacy_symlink_only_installation_migrates_to_checkout_with_no_prior_xdg_state() -> TestResult {
    let tmp = TempDir::new()?;
    let canonical_tmp = canonical_for_matching(tmp.path())?;
    let origin = canonical_tmp.join("origin");
    setup_git_origin(&origin);
    setup_git_overlay(&canonical_tmp, "legacy", &origin);

    let root = TempDir::new()?;
    let target = canonical_for_matching(root.path())?;

    // Simulate what a pre-rules/pre-checkout `over` left behind at this
    // same target root: content recursed and symlinked file by file, with
    // no `.git` and no XDG state ever written for it.
    let legacy_source = canonical_tmp.join("legacy");
    fs::create_dir_all(legacy_source.join("sub"))?;
    fs::write(legacy_source.join("a.txt"), "a")?;
    fs::write(legacy_source.join("sub/b.txt"), "b")?;
    fs::create_dir_all(target.join("sub"))?;
    std::os::unix::fs::symlink(legacy_source.join("a.txt"), target.join("a.txt"))?;
    std::os::unix::fs::symlink(legacy_source.join("sub/b.txt"), target.join("sub/b.txt"))?;

    // A fresh, empty `$XDG_STATE_HOME` — the issue's explicit requirement:
    // no prior `over` state directory of any kind, not even an empty one
    // `over` itself created.
    let xdg_state_home = TempDir::new()?;

    Command::cargo_bin("over")?
        .arg("--home")
        .arg(&canonical_tmp)
        .args(["apply", "legacy", "--target"])
        .arg(&target)
        .env("XDG_STATE_HOME", xdg_state_home.path())
        .assert()
        .success();

    assert!(
        target.join(".git").exists(),
        "legacy install should have been migrated to a checkout"
    );
    // Source-owned overlay entries are reapplied after the clone; their
    // locations survive as links while repository content is provisioned.
    assert_eq!(
        fs::read_link(target.join("a.txt"))?,
        legacy_source.join("a.txt")
    );
    assert_eq!(
        fs::read_link(target.join("sub/b.txt"))?,
        legacy_source.join("sub/b.txt")
    );
    assert_eq!(
        git2::Repository::open(&target)?.head()?.target(),
        git2::Repository::open(&origin)?.head()?.target()
    );
    Ok(())
}

#[test]
#[cfg(unix)]
fn legacy_symlink_installation_with_drift_is_reported_as_conflict_not_replaced() -> TestResult {
    let tmp = TempDir::new()?;
    let canonical_tmp = canonical_for_matching(tmp.path())?;
    let origin = canonical_tmp.join("origin");
    setup_git_origin(&origin);
    setup_git_overlay(&canonical_tmp, "legacy2", &origin);

    let root = TempDir::new()?;
    let target = canonical_for_matching(root.path())?;

    let legacy_source = canonical_tmp.join("legacy_source2");
    fs::create_dir_all(&legacy_source)?;
    fs::write(legacy_source.join("a.txt"), "a")?;
    std::os::unix::fs::symlink(legacy_source.join("a.txt"), target.join("a.txt"))?;
    // A real, non-symlink file mixed in — drift from what a legacy `over`
    // install alone would ever have produced. Must never be silently
    // discarded/replaced.
    fs::write(target.join("foreign.txt"), "not from over")?;

    let xdg_state_home = TempDir::new()?;

    Command::cargo_bin("over")?
        .arg("--home")
        .arg(&canonical_tmp)
        .args(["apply", "legacy2", "--target"])
        .arg(&target)
        .env("XDG_STATE_HOME", xdg_state_home.path())
        .assert()
        .failure();

    assert!(
        !target.join(".git").exists(),
        "conflicting install must never be migrated"
    );
    assert!(
        target.join("foreign.txt").exists(),
        "conflicting content must remain untouched"
    );
    assert_eq!(
        fs::read_to_string(target.join("foreign.txt"))?,
        "not from over"
    );
    assert!(
        target.join("a.txt").is_symlink(),
        "pre-existing legacy symlink must remain untouched"
    );
    Ok(())
}

// ── unapply integration tests ────────────────────────────────────────────

/// Apply opt-in never authorizes implicit unapplication of the host.
#[test]
fn unapply_without_context_rejects_the_configured_host_overlay() -> TestResult {
    let repo = setup_overlay_repo();
    fs::write(
        repo.path().join("over.toml"),
        b"host_overlay = \"dev\"\napply.default_to_host = true",
    )?;
    let root = TempDir::new()?;
    Command::cargo_bin("over")?
        .current_dir(repo.path().parent().unwrap())
        .arg("--home")
        .arg(repo.path())
        .args(["unapply", "--target"])
        .arg(root.path())
        .assert()
        .failure()
        .stderr(contains("cannot infer an overlay"));
    Ok(())
}

#[test]
fn unapply_before_apply_reports_already_absent() -> TestResult {
    let repo = setup_overlay_repo();
    let root = TempDir::new()?;
    Command::cargo_bin("over")?
        .arg("--home")
        .arg(repo.path())
        .args(["unapply", "dev", "--yes", "--target"])
        .arg(root.path())
        .assert()
        .success()
        .stdout(contains("already absent"));
    Ok(())
}

#[test]
fn unapply_removes_applied_symlink_and_apply_restores_it() -> TestResult {
    let repo = setup_overlay_repo();
    fs::write(repo.path().join("dev").join("file.txt"), b"content")?;
    let root = TempDir::new()?;

    Command::cargo_bin("over")?
        .arg("--home")
        .arg(repo.path())
        .args(["apply", "dev", "--target"])
        .arg(root.path())
        .arg("--force")
        .assert()
        .success();
    assert!(root.path().join("file.txt").is_symlink());

    Command::cargo_bin("over")?
        .arg("--home")
        .arg(repo.path())
        .args(["unapply", "dev", "--yes", "--target"])
        .arg(root.path())
        .assert()
        .success()
        .stdout(contains("remove:"));
    assert!(!root.path().join("file.txt").exists());
    // Overlay source is untouched.
    assert!(repo.path().join("dev").join("file.txt").exists());

    // Reversible: a plain `over apply` restores it fully.
    Command::cargo_bin("over")?
        .arg("--home")
        .arg(repo.path())
        .args(["apply", "dev", "--target"])
        .arg(root.path())
        .arg("--force")
        .assert()
        .success();
    assert!(root.path().join("file.txt").is_symlink());
    Ok(())
}

#[test]
fn unapply_leaves_foreign_file_untouched_and_fails() -> TestResult {
    let repo = setup_overlay_repo();
    fs::write(repo.path().join("dev").join("file.txt"), b"overlay")?;
    let root = TempDir::new()?;
    fs::write(root.path().join("file.txt"), b"existing")?;

    Command::cargo_bin("over")?
        .arg("--home")
        .arg(repo.path())
        .args(["unapply", "dev", "--yes", "--target"])
        .arg(root.path())
        .assert()
        .failure()
        .stdout(contains("skip:"));

    assert_eq!(fs::read(root.path().join("file.txt"))?, b"existing");
    Ok(())
}

#[test]
fn unapply_dry_run_reports_without_mutating() -> TestResult {
    let repo = setup_overlay_repo();
    fs::write(repo.path().join("dev").join("file.txt"), b"content")?;
    let root = TempDir::new()?;

    Command::cargo_bin("over")?
        .arg("--home")
        .arg(repo.path())
        .args(["apply", "dev", "--target"])
        .arg(root.path())
        .arg("--force")
        .assert()
        .success();

    Command::cargo_bin("over")?
        .arg("--home")
        .arg(repo.path())
        .args(["unapply", "dev", "--target"])
        .arg(root.path())
        .arg("--dry-run")
        .assert()
        .success()
        .stdout(contains("remove:"));

    assert!(root.path().join("file.txt").is_symlink());
    Ok(())
}

// ── show integration tests ──────────────────────────────────────────────

#[test]
fn show_overlay_with_target() -> TestResult {
    let tmp = TempDir::new()?;
    let ov = tmp.path().join("myoverlay");
    fs::create_dir_all(&ov)?;
    let target_path = tmp.path().join("target_user");
    let target_str = target_path.to_string_lossy().to_string();
    // Escape backslashes so Windows paths don't get misparsed as TOML
    // unicode escape sequences; `target_str` (unescaped) is still what the
    // CLI should echo back verbatim once round-tripped through TOML.
    let target_toml = target_str.replace('\\', "\\\\");
    let toml_content = format!(
        "target = \"{}\"\ndescription = \"My test overlay\"",
        target_toml
    );
    fs::write(ov.join("over.toml"), toml_content.as_bytes())?;

    Command::cargo_bin("over")?
        .arg("--home")
        .arg(tmp.path())
        .args(["show", "myoverlay"])
        .assert()
        .success()
        .stdout(contains("myoverlay"))
        .stdout(contains(&target_str))
        .stdout(contains("My test overlay"))
        .stdout(contains("Configuration:"));
    Ok(())
}

// ── new integration tests ───────────────────────────────────────────────

#[test]
fn new_overlay_creates_toml_descriptor() -> TestResult {
    let tmp = TempDir::new()?;
    // Use a non-existent target so no absorb prompt triggers
    let target = tmp.path().join("nonexistent_target");

    Command::cargo_bin("over")?
        .arg("--home")
        .arg(tmp.path())
        .args(["new", "myoverlay", target.to_str().unwrap()])
        .assert()
        .success()
        .stdout(contains("myoverlay"))
        .stdout(contains("(toml)"));

    // Verify the overlay directory was created
    assert!(tmp.path().join("myoverlay").is_dir());
    // Verify the descriptor file was created
    let descriptor = tmp.path().join("myoverlay/over.toml");
    assert!(descriptor.exists());
    let content = fs::read_to_string(&descriptor)?;
    assert!(
        content.starts_with("#:schema https://noirbizarre.github.io/over/schemas/overlay.json\n")
    );
    assert!(content.contains("target"));
    assert!(content.contains(target.to_str().unwrap()));
    Ok(())
}

#[test]
fn new_overlay_creates_yaml_descriptor() -> TestResult {
    let tmp = TempDir::new()?;
    let target = tmp.path().join("nonexistent_target");

    Command::cargo_bin("over")?
        .arg("--home")
        .arg(tmp.path())
        .args([
            "new",
            "yamloverlay",
            target.to_str().unwrap(),
            "--format",
            "yaml",
        ])
        .assert()
        .success()
        .stdout(contains("yamloverlay"))
        .stdout(contains("(yaml)"));

    // Verify yaml descriptor was created (not toml)
    let descriptor = tmp.path().join("yamloverlay/over.yaml");
    assert!(descriptor.exists());
    assert!(!tmp.path().join("yamloverlay/over.toml").exists());
    let content = fs::read_to_string(&descriptor)?;
    assert!(
        content.starts_with("# $schema: https://noirbizarre.github.io/over/schemas/overlay.json\n")
    );
    assert!(content.contains("target:"));
    Ok(())
}

#[test]
fn new_overlay_dry_run_does_not_write() -> TestResult {
    let tmp = TempDir::new()?;
    let target = tmp.path().join("nonexistent_target");

    Command::cargo_bin("over")?
        .arg("--home")
        .arg(tmp.path())
        .args(["new", "dryoverlay", target.to_str().unwrap(), "--dry-run"])
        .assert()
        .success()
        .stdout(contains("Descriptor content (dry-run)"))
        .stdout(contains(
            "#:schema https://noirbizarre.github.io/over/schemas/overlay.json",
        ));

    // The overlay directory should NOT exist
    assert!(!tmp.path().join("dryoverlay").is_dir());
    // No descriptor should exist
    assert!(!tmp.path().join("dryoverlay/over.toml").exists());
    Ok(())
}

#[test]
fn new_overlay_already_exists_fails() -> TestResult {
    let tmp = TempDir::new()?;
    let overlay_dir = tmp.path().join("existing");
    fs::create_dir_all(&overlay_dir)?;
    fs::write(overlay_dir.join("over.toml"), b"target = \"~\"")?;
    let target = tmp.path().join("nonexistent_target");

    Command::cargo_bin("over")?
        .arg("--home")
        .arg(tmp.path())
        .args(["new", "existing", target.to_str().unwrap()])
        .assert()
        .failure()
        .stderr(contains("overlay already exists"));
    Ok(())
}

#[test]
fn new_overlay_force_overwrites_existing() -> TestResult {
    let tmp = TempDir::new()?;
    let overlay_dir = tmp.path().join("forced");
    fs::create_dir_all(&overlay_dir)?;
    fs::write(overlay_dir.join("over.toml"), b"target = \"~\"")?;
    let target = tmp.path().join("nonexistent_target");

    Command::cargo_bin("over")?
        .arg("--home")
        .arg(tmp.path())
        .args(["new", "forced", target.to_str().unwrap(), "--force"])
        .assert()
        .success()
        .stdout(contains("forced"));

    // Verify the descriptor was overwritten with new target
    let content = fs::read_to_string(overlay_dir.join("over.toml"))?;
    assert!(content.contains(target.to_str().unwrap()));
    Ok(())
}

#[test]
fn new_overlay_nested_path() -> TestResult {
    let tmp = TempDir::new()?;
    let target = tmp.path().join("nonexistent_target");

    Command::cargo_bin("over")?
        .arg("--home")
        .arg(tmp.path())
        .args(["new", "apps/nested/deep", target.to_str().unwrap()])
        .assert()
        .success()
        .stdout(contains("apps/nested/deep"));

    // Verify the nested directory structure was created
    assert!(tmp.path().join("apps/nested/deep").is_dir());
    assert!(tmp.path().join("apps/nested/deep/over.toml").exists());
    Ok(())
}

#[test]
fn new_overlay_reads_format_from_root_config() -> TestResult {
    let tmp = TempDir::new()?;
    // Write root config with format preference
    fs::write(tmp.path().join("over.toml"), b"format = \"yaml\"")?;
    let target = tmp.path().join("nonexistent_target");

    Command::cargo_bin("over")?
        .arg("--home")
        .arg(tmp.path())
        .args(["new", "fromconfig", target.to_str().unwrap()])
        .assert()
        .success()
        .stdout(contains("(yaml)"));

    // Should create yaml descriptor, not toml
    assert!(tmp.path().join("fromconfig/over.yaml").exists());
    assert!(!tmp.path().join("fromconfig/over.toml").exists());
    Ok(())
}

#[test]
fn new_overlay_format_flag_overrides_root_config() -> TestResult {
    let tmp = TempDir::new()?;
    // Root config says yaml
    fs::write(tmp.path().join("over.toml"), b"format = \"yaml\"")?;
    let target = tmp.path().join("nonexistent_target");

    // But --format toml should win
    Command::cargo_bin("over")?
        .arg("--home")
        .arg(tmp.path())
        .args([
            "new",
            "flagwins",
            target.to_str().unwrap(),
            "--format",
            "toml",
        ])
        .assert()
        .success()
        .stdout(contains("(toml)"));

    assert!(tmp.path().join("flagwins/over.toml").exists());
    assert!(!tmp.path().join("flagwins/over.yaml").exists());
    Ok(())
}

#[rstest::rstest]
#[case("toml", "#:schema")]
#[case("yaml", "# $schema:")]
fn a_new_overlay_with_the_default_target_loads_with_only_a_schema_header(
    #[case] format: &str,
    #[case] directive: &str,
) -> TestResult {
    let tmp = TempDir::new()?;

    Command::cargo_bin("over")?
        .arg("--home")
        .arg(tmp.path())
        .args(["new", "homeoverlay", "~", "--force", "--format", format])
        .assert()
        .success()
        .stdout(contains("homeoverlay"));

    let content = fs::read_to_string(tmp.path().join(format!("homeoverlay/over.{format}")))?;
    assert_eq!(
        content,
        format!("{directive} https://noirbizarre.github.io/over/schemas/overlay.json\n")
    );
    Command::cargo_bin("over")?
        .arg("--home")
        .arg(tmp.path())
        .arg("list")
        .assert()
        .success()
        .stdout(contains("homeoverlay"));
    Ok(())
}

#[test]
fn new_overlay_with_tilde_subdir_target() -> TestResult {
    let tmp = TempDir::new()?;

    Command::cargo_bin("over")?
        .arg("--home")
        .arg(tmp.path())
        .args(["new", "suboverlay", "~/.config/myapp"])
        .assert()
        .success();

    let content = fs::read_to_string(tmp.path().join("suboverlay/over.toml"))?;
    assert!(content.contains("~/.config/myapp"));
    Ok(())
}

#[test]
fn new_overlay_tilde_target_written_when_parent_overrides() -> TestResult {
    let tmp = TempDir::new()?;

    // Parent config defines a non-default target
    fs::write(tmp.path().join("over.toml"), "target = \"~/Documents\"")?;

    Command::cargo_bin("over")?
        .arg("--home")
        .arg(tmp.path())
        .args(["new", "childoverlay", "~", "--force"])
        .assert()
        .success();

    let content = fs::read_to_string(tmp.path().join("childoverlay/over.toml"))?;
    assert_eq!(
        content,
        "#:schema https://noirbizarre.github.io/over/schemas/overlay.json\ntarget = \"~\"\n",
        "target should be written when it differs from inherited parent target"
    );
    Ok(())
}

#[test]
fn new_overlay_debug_output() -> TestResult {
    let tmp = TempDir::new()?;
    let target = tmp.path().join("nonexistent_target");

    Command::cargo_bin("over")?
        .arg("--home")
        .arg(tmp.path())
        .arg("--debug")
        .args(["new", "debugoverlay", target.to_str().unwrap()])
        .assert()
        .success()
        .stderr(contains("overlay_root"))
        .stderr(contains("descriptor"))
        .stderr(contains("format"));
    Ok(())
}

// ── add integration tests (symlink handling) ──────────────────────────────

#[test]
#[cfg(unix)]
fn add_symlink_to_overlay_dry_run() -> TestResult {
    let repo = setup_overlay_repo();
    // Create a symlink that points into the overlay root
    let target_file = repo.path().join("sample.txt");
    fs::write(&target_file, b"hello")?;
    let link_path = repo.path().join("link_to_sample.txt");
    std::os::unix::fs::symlink(&target_file, &link_path)?;

    let mut cmd = Command::cargo_bin("over")?;
    cmd.arg("--home").arg(repo.path());
    cmd.args([
        "add",
        link_path.to_str().unwrap(),
        "-o",
        "dev",
        "--target",
        repo.path().to_str().unwrap(),
        "--dry-run",
    ]);
    cmd.assert().success();

    // A dry run moves nothing into the overlay and leaves the link alone.
    assert_eq!(fs::read_link(&link_path)?, target_file);
    assert_eq!(fs::read(&target_file)?, b"hello");
    assert!(!repo.path().join("dev/link_to_sample.txt").exists());
    Ok(())
}

// ── apply integration tests (install flag, no_prompt, no_uses) ────────────

#[rstest]
#[case::apply(false)]
#[case::preview(true)]
fn captured_apply_keeps_dependency_completions_without_ephemeral_progress(
    #[case] dry_run: bool,
) -> TestResult {
    let temp = TempDir::new()?;
    let source = temp.path().join("source");
    let target = temp.path().join("target");
    fs::create_dir_all(&target)?;
    for (name, config) in [
        ("base", ""),
        ("left", "uses = ['base']"),
        ("right", "uses = ['base']"),
        ("selected", "uses = ['left', 'right']"),
    ] {
        fs::create_dir_all(source.join(name))?;
        fs::write(source.join(name).join("over.toml"), config)?;
        fs::write(source.join(name).join(format!("{name}.txt")), name)?;
    }
    let mut command = Command::cargo_bin("over")?;
    command
        .env("NO_COLOR", "1")
        .env("XDG_STATE_HOME", temp.path().join("state"))
        .env("XDG_CACHE_HOME", temp.path().join("cache"))
        .arg("--home")
        .arg(&source)
        .args(["apply", "selected", "--no-prompt", "--target"])
        .arg(&target);
    if dry_run {
        command.arg("--dry-run");
    }
    let output = command.assert().success().get_output().clone();
    let stdout = String::from_utf8(output.stdout)?;
    let stderr = String::from_utf8(output.stderr)?;
    let completions: Vec<_> = stdout
        .lines()
        .filter(|line| line.contains("Applied overlay"))
        .collect();
    assert_eq!(completions.len(), 4);
    for (line, name) in completions
        .iter()
        .zip(["base", "left", "right", "selected"])
    {
        assert!(
            line.contains(&format!("Applied overlay {name} to")),
            "{line}"
        );
    }
    assert!(!stdout.contains("Applying overlay"));
    assert!(!stderr.contains("Applying overlay"));
    assert!(!stdout.contains('\x1b'));
    assert!(!stderr.contains('\x1b'));
    if dry_run {
        assert!(stdout.contains("create"));
        assert!(!target.join("base.txt").exists());
    } else {
        assert_eq!(fs::read_to_string(target.join("base.txt"))?, "base");
    }
    Ok(())
}

#[test]
fn apply_overlay_no_uses_dry_run() -> TestResult {
    let repo = setup_overlay_repo();
    let sandbox = TempDir::new()?;
    let mut cmd = isolated_command(repo.path(), sandbox.path())?;
    cmd.args(["apply", "dev", "--dry-run", "--no-uses"]);
    cmd.assert().success();
    Ok(())
}

#[test]
fn apply_overlay_no_uses_skips_composed_overlay() -> TestResult {
    let tmp = TempDir::new()?;
    let child = tmp.path().join("child");
    fs::create_dir_all(&child)?;
    fs::write(child.join("over.toml"), b"target = \"~\"")?;
    let parent = tmp.path().join("parent");
    fs::create_dir_all(&parent)?;
    fs::write(
        parent.join("over.toml"),
        b"target = \"~\"\nuses = [\"child\"]",
    )?;

    let sandbox = TempDir::new()?;
    isolated_command(tmp.path(), sandbox.path())?
        .args(["apply", "parent", "--dry-run", "--no-uses"])
        .assert()
        .success();
    Ok(())
}

#[test]
fn apply_overlay_debug_output() -> TestResult {
    let repo = setup_overlay_repo();
    let sandbox = TempDir::new()?;
    isolated_command(repo.path(), sandbox.path())?
        .arg("--debug")
        .args(["apply", "dev", "--dry-run"])
        .assert()
        .success()
        .stderr(contains("CLI args"))
        .stderr(contains("repository"))
        .stderr(contains("resolved overlay"));
    Ok(())
}

#[test]
fn apply_overlay_with_uses_debug_output() -> TestResult {
    let tmp = TempDir::new()?;
    let child = tmp.path().join("child");
    fs::create_dir_all(&child)?;
    fs::write(child.join("over.toml"), b"target = \"~\"")?;
    let parent = tmp.path().join("parent");
    fs::create_dir_all(&parent)?;
    fs::write(
        parent.join("over.toml"),
        b"target = \"~\"\nuses = [\"child\"]",
    )?;

    let sandbox = TempDir::new()?;
    isolated_command(tmp.path(), sandbox.path())?
        .arg("--debug")
        .args(["apply", "parent", "--dry-run"])
        .assert()
        .success()
        .stderr(contains("used overlay"));
    Ok(())
}

#[test]
fn apply_overlay_no_prompt_dry_run() -> TestResult {
    let repo = setup_overlay_repo();
    let sandbox = TempDir::new()?;
    let mut cmd = isolated_command(repo.path(), sandbox.path())?;
    cmd.args(["apply", "dev", "--dry-run", "--no-prompt"]);
    cmd.assert().success();
    Ok(())
}

#[test]
fn apply_overlay_with_force_dry_run() -> TestResult {
    let repo = setup_overlay_repo();
    let sandbox = TempDir::new()?;
    let mut cmd = isolated_command(repo.path(), sandbox.path())?;
    cmd.args(["apply", "dev", "--dry-run", "--force"]);
    cmd.assert().success();
    Ok(())
}

#[test]
fn apply_overlay_with_root_dry_run() -> TestResult {
    let repo = setup_overlay_repo();
    let target_root = repo.path().join("target_root");
    fs::create_dir_all(&target_root)?;
    let sandbox = TempDir::new()?;
    let mut cmd = isolated_command(repo.path(), sandbox.path())?;
    cmd.args([
        "apply",
        "dev",
        "--dry-run",
        "--target",
        target_root.to_str().unwrap(),
    ]);
    cmd.assert().success();
    Ok(())
}

#[test]
fn apply_nonexistent_overlay_fails() -> TestResult {
    let tmp = TempDir::new()?;

    Command::cargo_bin("over")?
        .arg("--home")
        .arg(tmp.path())
        .args(["apply", "does_not_exist", "--no-prompt"])
        .assert()
        .failure()
        .stderr(contains("error:"));
    Ok(())
}

// ── show integration tests (all overlay fields) ──────────────────────────

#[test]
fn show_overlay_with_uses() -> TestResult {
    let tmp = TempDir::new()?;
    // Create the used overlay first
    let base = tmp.path().join("base");
    fs::create_dir_all(&base)?;
    fs::write(base.join("over.toml"), b"target = \"~\"")?;
    // Create the overlay that uses base
    let ov = tmp.path().join("myoverlay");
    fs::create_dir_all(&ov)?;
    fs::write(ov.join("over.toml"), b"target = \"~\"\nuses = [\"base\"]")?;

    Command::cargo_bin("over")?
        .arg("--home")
        .arg(tmp.path())
        .args(["show", "myoverlay", "--verbose"])
        .assert()
        .success()
        .stdout(contains("myoverlay"))
        .stdout(contains("uses (scope:"))
        .stdout(contains("base"));
    Ok(())
}

#[test]
fn show_overlay_with_git_repos() -> TestResult {
    let tmp = TempDir::new()?;
    let ov = tmp.path().join("gitoverlay");
    fs::create_dir_all(&ov)?;
    fs::write(
        ov.join("over.toml"),
        br#"target = "~"
[git.myapp]
url = "https://github.com/user/myapp.git"
"#,
    )?;

    Command::cargo_bin("over")?
        .arg("--home")
        .arg(tmp.path())
        .args(["show", "gitoverlay", "--verbose"])
        .assert()
        .success()
        .stdout(contains("gitoverlay"))
        .stdout(contains("git:"))
        .stdout(contains("myapp"))
        .stdout(contains("https://github.com/user/myapp.git").not());
    Ok(())
}

#[test]
fn show_overlay_with_symlink_directory_rule() -> TestResult {
    let tmp = TempDir::new()?;
    let ov = tmp.path().join("linkdir_overlay");
    fs::create_dir_all(&ov)?;
    fs::write(
        ov.join("over.toml"),
        br#"target = "~"
[[rules]]
path = ".config/nvim"
mode = "symlink-directory"
"#,
    )?;

    Command::cargo_bin("over")?
        .arg("--home")
        .arg(tmp.path())
        .args(["show", "linkdir_overlay", "--verbose"])
        .assert()
        .success()
        .stdout(contains("linkdir_overlay"))
        .stdout(contains("mode: symlink-directory"))
        .stdout(contains(".config/nvim"));
    Ok(())
}

/// #126: `over show` displays resolved `rules` when configured.
#[test]
fn show_overlay_with_materialization_rules() -> TestResult {
    let tmp = TempDir::new()?;
    let ov = tmp.path().join("rules_overlay");
    fs::create_dir_all(&ov)?;
    fs::write(
        ov.join("over.toml"),
        br#"target = "~"
mode = "symlink-directory"

[[rules]]
path = "special"
mode = "symlink"
"#,
    )?;

    Command::cargo_bin("over")?
        .arg("--home")
        .arg(tmp.path())
        .args(["show", "rules_overlay", "--verbose"])
        .assert()
        .success()
        .stdout(contains("rules_overlay"))
        .stdout(contains("mode: symlink-directory"))
        .stdout(contains("rule 1:"))
        .stdout(contains(
            "rule 1: special\n      target: unchanged\n      mode: symlink",
        ));
    Ok(())
}

#[test]
fn show_reports_install_hook_counts() -> TestResult {
    let tmp = TempDir::new()?;
    fs::write(tmp.path().join("over.toml"), "target = '~'\n")?;
    let ov = tmp.path().join("install_overlay");
    fs::create_dir_all(&ov)?;
    fs::write(
        ov.join("over.toml"),
        br#"target = "~"
[hooks]
install = ["echo install"]
"#,
    )?;

    Command::cargo_bin("over")?
        .arg("--home")
        .arg(tmp.path())
        .args(["show", "install_overlay", "--verbose"])
        .assert()
        .success()
        .stdout(contains("install_overlay"))
        .stdout(contains("install: 1"));
    Ok(())
}

// ── over git integration tests ────────────────────────────────────────────

#[test]
fn over_git_add_dry_run() -> TestResult {
    let tmp = TempDir::new()?;
    let canonical_tmp = canonical_for_matching(tmp.path())?;
    let ov = canonical_tmp.join("gitov");
    fs::create_dir_all(&ov)?;
    // Escape backslashes so Windows paths don't get misparsed as TOML
    // unicode escape sequences.
    let target_str = canonical_tmp.to_string_lossy().replace('\\', "\\\\");
    fs::write(ov.join("over.toml"), format!("target = \"{}\"", target_str))?;
    let repo_dir = canonical_tmp.join("repo");
    fs::create_dir_all(&repo_dir)?;
    let test_file = repo_dir.join("test.txt");
    fs::write(&test_file, b"content")?;
    std::process::Command::new("git")
        .args(["init"])
        .current_dir(&repo_dir)
        .output()?;

    Command::cargo_bin("over")?
        .arg("--home")
        .arg(&canonical_tmp)
        .arg("git")
        .arg("add")
        .arg(test_file.to_str().unwrap())
        .arg("-o")
        .arg("gitov")
        .arg("--dry-run")
        .current_dir(&repo_dir)
        .assert()
        .success();
    Ok(())
}

type GitAddSetupResult = Result<(TempDir, PathBuf, PathBuf, PathBuf, &'static str), Box<dyn Error>>;
type GitAddSetup = fn() -> GitAddSetupResult;

fn setup_git_add_plain_repo() -> GitAddSetupResult {
    let tmp = TempDir::new()?;
    let canonical_tmp = canonical_for_matching(tmp.path())?;
    let ov = canonical_tmp.join("gitov_debug");
    fs::create_dir_all(&ov)?;
    let target_str = canonical_tmp.to_string_lossy().replace('\\', "\\\\");
    fs::write(ov.join("over.toml"), format!("target = \"{}\"", target_str))?;
    let repo_dir = canonical_tmp.join("repo");
    fs::create_dir_all(&repo_dir)?;
    let test_file = repo_dir.join("test.txt");
    fs::write(&test_file, b"content")?;
    std::process::Command::new("git")
        .args(["init"])
        .current_dir(&repo_dir)
        .output()?;
    Ok((tmp, canonical_tmp, repo_dir, test_file, "gitov_debug"))
}

/// Bare repo living at `<repo_dir>/.git`, mirroring `over`'s
/// worktree-workspace convention.
fn setup_git_add_bare_repo() -> GitAddSetupResult {
    let tmp = TempDir::new()?;
    let canonical_tmp = canonical_for_matching(tmp.path())?;
    let repo_dir = canonical_tmp.join("repo");
    fs::create_dir_all(&repo_dir)?;
    let target_str = repo_dir.to_string_lossy().replace('\\', "\\\\");
    let ov = canonical_tmp.join("gitov_bare");
    fs::create_dir_all(&ov)?;
    fs::write(ov.join("over.toml"), format!("target = \"{}\"", target_str))?;
    let test_file = repo_dir.join("test.txt");
    fs::write(&test_file, b"content")?;
    git2::Repository::init_bare(repo_dir.join(".git"))?;
    Ok((tmp, canonical_tmp, repo_dir, test_file, "gitov_bare"))
}

fn setup_git_add_linked_worktree() -> GitAddSetupResult {
    let tmp = TempDir::new()?;
    let canonical_tmp = canonical_for_matching(tmp.path())?;
    let main_repo = canonical_tmp.join("main");
    fs::create_dir_all(&main_repo)?;
    std::process::Command::new("git")
        .args(["init"])
        .current_dir(&main_repo)
        .output()?;
    std::process::Command::new("git")
        // See setup_git_origin: avoid inheriting ambient signing config.
        .args([
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.com",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(["commit", "--allow-empty", "-m", "init"])
        .current_dir(&main_repo)
        .output()?;

    let worktree_dir = canonical_tmp.join("worktree");
    std::process::Command::new("git")
        .args(["worktree", "add", "-b", "feature"])
        .arg(&worktree_dir)
        .current_dir(&main_repo)
        .output()?;

    // The overlay target must match the *main* repo root, not the worktree
    // path: `main_repo_root()` resolves worktrees back to the main repo
    // since overlay configs are keyed by the main repo path (see its doc
    // comment in `src/cli/git/mod.rs`).
    let target_str = main_repo.to_string_lossy().replace('\\', "\\\\");
    let ov = canonical_tmp.join("gitov_worktree");
    fs::create_dir_all(&ov)?;
    fs::write(ov.join("over.toml"), format!("target = \"{}\"", target_str))?;
    // File must live under the resolved overlay target (the main repo),
    // even though the command runs from the linked worktree's directory.
    let test_file = main_repo.join("test.txt");
    fs::write(&test_file, b"content")?;
    Ok((
        tmp,
        canonical_tmp,
        worktree_dir,
        test_file,
        "gitov_worktree",
    ))
}

/// `over git add --debug` prints its own `"repository"`/`"resolved
/// overlay"` (or bare-repo/worktree-specific) debug lines across every repo
/// topology it must handle — one parametrized test per topology instead of
/// three near-identical copies of the same Command/assert boilerplate.
#[rstest]
#[case::plain_repo(setup_git_add_plain_repo as GitAddSetup, &["repository", "resolved overlay"][..])]
#[case::bare_repo(setup_git_add_bare_repo as GitAddSetup, &["worktree workspace (bare repo)"][..])]
#[case::linked_worktree(setup_git_add_linked_worktree as GitAddSetup, &["worktree"][..])]
fn over_git_add_debug_output(
    #[case] setup: GitAddSetup,
    #[case] expected_stderr: &[&str],
) -> TestResult {
    let (_tmp, home, workdir, test_file, overlay_name) = setup()?;

    let mut cmd = Command::cargo_bin("over")?;
    cmd.arg("--home")
        .arg(&home)
        .arg("--debug")
        .arg("git")
        .arg("add")
        .arg(test_file.to_str().unwrap())
        .arg("-o")
        .arg(overlay_name)
        .arg("--dry-run")
        .current_dir(&workdir);

    let mut assert = cmd.assert().success();
    for expected in expected_stderr {
        assert = assert.stderr(contains(*expected));
    }
    Ok(())
}

type GitMountSetupResult = Result<(TempDir, PathBuf, PathBuf, &'static str), Box<dyn Error>>;
type GitMountSetup = fn() -> GitMountSetupResult;

fn setup_git_mount_plain_repo() -> GitMountSetupResult {
    let tmp = TempDir::new()?;
    let canonical_tmp = canonical_for_matching(tmp.path())?;
    let ov = canonical_tmp.join("gitov_mount");
    fs::create_dir_all(&ov)?;
    let target_str = canonical_tmp.to_string_lossy().replace('\\', "\\\\");
    fs::write(ov.join("over.toml"), format!("target = \"{}\"", target_str))?;
    let repo_dir = canonical_tmp.join("repo");
    fs::create_dir_all(&repo_dir)?;
    std::process::Command::new("git")
        .args(["init"])
        .current_dir(&repo_dir)
        .output()?;
    Ok((tmp, canonical_tmp, repo_dir, "gitov_mount"))
}

/// Exercises the local-repo property inspection (origin remote, current
/// branch, non-origin remotes, and linked-worktree detection) so it
/// actually runs instead of short-circuiting on an empty repo: two remotes
/// configured, run from a linked worktree so `is_worktree()` is true and
/// the named-worktree detection/resolution path also runs.
fn setup_git_mount_linked_worktree_with_remotes() -> GitMountSetupResult {
    let tmp = TempDir::new()?;
    let canonical_tmp = canonical_for_matching(tmp.path())?;
    let main_repo = canonical_tmp.join("main");
    fs::create_dir_all(&main_repo)?;
    std::process::Command::new("git")
        .args(["init"])
        .current_dir(&main_repo)
        .output()?;
    std::process::Command::new("git")
        // See setup_git_origin: avoid inheriting ambient signing config.
        .args([
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.com",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(["commit", "--allow-empty", "-m", "init"])
        .current_dir(&main_repo)
        .output()?;
    std::process::Command::new("git")
        .args(["remote", "add", "origin", "https://example.com/origin.git"])
        .current_dir(&main_repo)
        .output()?;
    std::process::Command::new("git")
        .args([
            "remote",
            "add",
            "upstream",
            "https://example.com/upstream.git",
        ])
        .current_dir(&main_repo)
        .output()?;

    let worktree_dir = canonical_tmp.join("worktree");
    std::process::Command::new("git")
        .args(["worktree", "add", "-b", "feature"])
        .arg(&worktree_dir)
        .current_dir(&main_repo)
        .output()?;

    let target_str = main_repo.to_string_lossy().replace('\\', "\\\\");
    let ov = canonical_tmp.join("gitov_mount_props");
    fs::create_dir_all(&ov)?;
    fs::write(ov.join("over.toml"), format!("target = \"{}\"", target_str))?;
    Ok((tmp, canonical_tmp, worktree_dir, "gitov_mount_props"))
}

/// `over git mount --debug` prints its own `"repository"`/`"resolved
/// overlay"` debug lines before any interactive prompt — for both a plain
/// repo and a linked worktree with remotes configured (exercising the
/// property-inspection path) — one parametrized test instead of two. The
/// subsequent interactive export-selection prompt still runs with a piped
/// (immediately-closed) stdin, so it fails fast without hanging; only the
/// debug output printed before that prompt is asserted on.
#[rstest]
#[case::plain_repo(setup_git_mount_plain_repo as GitMountSetup)]
#[case::linked_worktree_with_remotes(setup_git_mount_linked_worktree_with_remotes as GitMountSetup)]
fn over_git_mount_debug_output(#[case] setup: GitMountSetup) -> TestResult {
    let (tmp, home, workdir, overlay_name) = setup()?;

    Command::cargo_bin("over")?
        .arg("--home")
        .arg(&home)
        .arg("--debug")
        .arg("git")
        .arg("mount")
        .arg("-o")
        .arg(overlay_name)
        .current_dir(&workdir)
        .env("HOME", tmp.path())
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env_remove("GIT_AUTHOR_NAME")
        .env_remove("GIT_AUTHOR_EMAIL")
        .assert()
        .stderr(contains("repository"))
        .stderr(contains("resolved overlay"));
    Ok(())
}

#[test]
fn over_git_status_no_overlay_configured() -> TestResult {
    let tmp = TempDir::new()?;
    let ov = tmp.path().join("statusov");
    fs::create_dir_all(&ov)?;
    fs::write(ov.join("over.toml"), b"target = \"~\"")?;
    let repo_dir = tmp.path().join("repo");
    fs::create_dir_all(&repo_dir)?;
    std::process::Command::new("git")
        .args(["init"])
        .current_dir(&repo_dir)
        .output()?;

    Command::cargo_bin("over")?
        .arg("--home")
        .arg(tmp.path())
        .arg("git")
        .arg("status")
        .current_dir(&repo_dir)
        .assert()
        .failure()
        .stderr(contains("no overlay configured"));
    Ok(())
}

#[test]
fn over_git_status_with_overlay_configured() -> TestResult {
    let tmp = TempDir::new()?;
    let canonical_tmp = canonical_for_matching(tmp.path())?;
    let ov = canonical_tmp.join("statusov2");
    fs::create_dir_all(&ov)?;
    // Escape backslashes so Windows paths don't get misparsed as TOML
    // unicode escape sequences.
    let target_str = canonical_tmp.to_string_lossy().replace('\\', "\\\\");
    fs::write(ov.join("over.toml"), format!("target = \"{}\"", target_str))?;
    let repo_dir = canonical_tmp.join("repo");
    fs::create_dir_all(&repo_dir)?;
    std::process::Command::new("git")
        .args(["init"])
        .current_dir(&repo_dir)
        .output()?;
    std::process::Command::new("git")
        .args(["config", "--local", "over.overlay", "statusov2"])
        .current_dir(&repo_dir)
        .output()?;

    Command::cargo_bin("over")?
        .arg("--home")
        .arg(&canonical_tmp)
        .arg("git")
        .arg("status")
        .current_dir(&repo_dir)
        .assert()
        .success()
        .stdout(contains("statusov2"));
    Ok(())
}

#[test]
fn over_git_add_multiple_files_dry_run() -> TestResult {
    let tmp = TempDir::new()?;
    let canonical_tmp = canonical_for_matching(tmp.path())?;
    let ov = canonical_tmp.join("gitov_multi");
    fs::create_dir_all(&ov)?;
    // Escape backslashes so Windows paths don't get misparsed as TOML
    // unicode escape sequences.
    let target_str = canonical_tmp.to_string_lossy().replace('\\', "\\\\");
    fs::write(ov.join("over.toml"), format!("target = \"{}\"", target_str))?;
    let repo_dir = canonical_tmp.join("repo");
    fs::create_dir_all(&repo_dir)?;
    let file_a = repo_dir.join("a.txt");
    let file_b = repo_dir.join("b.txt");
    fs::write(&file_a, b"aaa")?;
    fs::write(&file_b, b"bbb")?;
    std::process::Command::new("git")
        .args(["init"])
        .current_dir(&repo_dir)
        .output()?;

    Command::cargo_bin("over")?
        .arg("--home")
        .arg(&canonical_tmp)
        .arg("git")
        .arg("add")
        .arg(file_a.to_str().unwrap())
        .arg(file_b.to_str().unwrap())
        .arg("-o")
        .arg("gitov_multi")
        .arg("--dry-run")
        .current_dir(&repo_dir)
        .assert()
        .success();
    Ok(())
}

#[test]
fn over_git_add_directory_dry_run() -> TestResult {
    let tmp = TempDir::new()?;
    let canonical_tmp = canonical_for_matching(tmp.path())?;
    let ov = canonical_tmp.join("gitov_dir");
    fs::create_dir_all(&ov)?;
    // Escape backslashes so Windows paths don't get misparsed as TOML
    // unicode escape sequences.
    let target_str = canonical_tmp.to_string_lossy().replace('\\', "\\\\");
    fs::write(ov.join("over.toml"), format!("target = \"{}\"", target_str))?;
    let repo_dir = canonical_tmp.join("repo");
    fs::create_dir_all(&repo_dir)?;
    let dir = repo_dir.join("mydir");
    fs::create_dir_all(&dir)?;
    fs::write(dir.join("file.txt"), b"content")?;
    std::process::Command::new("git")
        .args(["init"])
        .current_dir(&repo_dir)
        .output()?;

    Command::cargo_bin("over")?
        .arg("--home")
        .arg(&canonical_tmp)
        .arg("git")
        .arg("add")
        .arg(dir.to_str().unwrap())
        .arg("-o")
        .arg("gitov_dir")
        .arg("--dry-run")
        .current_dir(&repo_dir)
        .assert()
        .success();
    Ok(())
}

#[test]
fn over_git_add_nonexistent_file_fails() -> TestResult {
    let tmp = TempDir::new()?;
    let canonical_tmp = canonical_for_matching(tmp.path())?;
    let ov = canonical_tmp.join("gitov_err");
    fs::create_dir_all(&ov)?;
    // Escape backslashes so Windows paths don't get misparsed as TOML
    // unicode escape sequences.
    let target_str = canonical_tmp.to_string_lossy().replace('\\', "\\\\");
    fs::write(ov.join("over.toml"), format!("target = \"{}\"", target_str))?;
    let repo_dir = canonical_tmp.join("repo");
    fs::create_dir_all(&repo_dir)?;
    std::process::Command::new("git")
        .args(["init"])
        .current_dir(&repo_dir)
        .output()?;

    Command::cargo_bin("over")?
        .arg("--home")
        .arg(&canonical_tmp)
        .arg("git")
        .arg("add")
        .arg("nonexistent_file.txt")
        .arg("-o")
        .arg("gitov_err")
        .current_dir(&repo_dir)
        .assert()
        .failure();
    Ok(())
}

#[test]
fn apply_conflict_no_prompt_fails() -> TestResult {
    let repo = setup_overlay_repo();
    let canonical = repo.path().canonicalize()?;
    // Create a file in the overlay
    let overlay_dir = canonical.join("dev");
    fs::write(overlay_dir.join("conflict.txt"), "from overlay")?;

    // Create the same file at the target location to provoke a conflict
    let target_root = canonical.join("target_root");
    fs::create_dir_all(&target_root)?;
    fs::write(target_root.join("conflict.txt"), "existing")?;

    // Apply with --no-prompt should fail on the conflict
    Command::cargo_bin("over")?
        .arg("--home")
        .arg(&canonical)
        .args([
            "apply",
            "dev",
            "--target",
            target_root.to_str().unwrap(),
            "--no-prompt",
        ])
        .assert()
        .failure()
        .stderr(contains("conflict"));
    Ok(())
}

#[test]
fn add_file_outside_root_fails() -> TestResult {
    let repo = setup_overlay_repo();
    let canonical = repo.path().canonicalize()?;

    // Create a file outside the --target directory
    let outside = TempDir::new()?;
    let outside_canonical = outside.path().canonicalize()?;
    let outside_file = outside_canonical.join("outside.txt");
    fs::write(&outside_file, "I am outside")?;

    // The --target is set to a subdirectory so the file is not under it
    let narrow_root = canonical.join("narrow");
    fs::create_dir_all(&narrow_root)?;

    Command::cargo_bin("over")?
        .arg("--home")
        .arg(&canonical)
        .args([
            "add",
            outside_file.to_str().unwrap(),
            "-o",
            "dev",
            "--target",
            narrow_root.to_str().unwrap(),
        ])
        .assert()
        .failure()
        .stderr(contains("not included in"));
    Ok(())
}

#[rstest]
#[case::bash("bash", "COMPREPLY")]
#[case::zsh("zsh", "#compdef over")]
#[case::fish("fish", "complete -c over")]
#[case::powershell("powershell", "over")]
#[case::elvish("elvish", "over")]
fn completion_prints_a_script_for_the_shell(
    #[case] shell: &str,
    #[case] marker: &str,
) -> TestResult {
    let mut cmd = Command::cargo_bin("over")?;
    cmd.args(["completion", shell]);
    cmd.assert().success().stdout(contains(marker));
    Ok(())
}

#[test]
fn completion_invalid_shell() -> TestResult {
    let mut cmd = Command::cargo_bin("over")?;
    cmd.args(["completion", "invalid"]);
    cmd.assert().failure();
    Ok(())
}

// ── virtual checkout integration tests (#141) ──────────────────────────────

/// An overlay resolving to a whole-overlay virtual checkout
/// (`defaults.materialization = "checkout"`), inside a `home` that is
/// itself the git repository `over` discovers as the checkout's source —
/// unlike `setup_git_overlay`'s `overlay.git` (a real clone of a separate
/// `origin`), there is no separate remote here at all.
fn setup_checkout_overlay(home: &Path, name: &str) -> PathBuf {
    let ov = home.join(name);
    fs::create_dir_all(&ov).unwrap();
    fs::write(
        ov.join("over.toml"),
        "target = \"~\"\nmode = \"checkout\"\n",
    )
    .unwrap();
    fs::write(ov.join("file.txt"), "original\n").unwrap();
    ov
}

fn commit_all(dir: &Path, message: &str) {
    git(dir, &["add", "-A"]);
    git(
        dir,
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.com",
            // See setup_git_origin: avoid inheriting ambient signing config.
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-m",
            message,
        ],
    );
}

#[test]
fn virtual_checkout_apply_materializes_files_with_no_git_directory() -> TestResult {
    let xdg_state_home = TempDir::new()?;
    let tmp = TempDir::new()?;
    let canonical_tmp = canonical_for_matching(tmp.path())?;
    setup_checkout_overlay(&canonical_tmp, "dotfiles");
    git(&canonical_tmp, &["init"]);
    commit_all(&canonical_tmp, "initial");

    let root = TempDir::new()?;
    Command::cargo_bin("over")?
        .arg("--home")
        .arg(&canonical_tmp)
        .args(["apply", "dotfiles", "--target"])
        .arg(root.path())
        .env("XDG_STATE_HOME", xdg_state_home.path())
        .assert()
        .success();

    assert_eq!(
        fs::read_to_string(root.path().join("file.txt"))?,
        "original\n"
    );
    assert!(!root.path().join(".git").exists());
    // The overlay's own descriptor must never be materialized as content.
    assert!(!root.path().join("over.toml").exists());
    Ok(())
}

#[test]
fn virtual_checkout_initializes_a_populated_root_and_preserves_local_additions() -> TestResult {
    let state = TempDir::new()?;
    let home = TempDir::new()?;
    let home_path = canonical_for_matching(home.path())?;
    setup_checkout_overlay(&home_path, "dotfiles");
    git(&home_path, &["init"]);
    commit_all(&home_path, "initial");
    let root = TempDir::new()?;
    fs::write(root.path().join("unrelated.txt"), "keep me\n")?;
    // Matching content is adoption, not a collision requiring a terminal.
    fs::write(root.path().join("file.txt"), "original\n")?;
    for _ in 0..2 {
        Command::cargo_bin("over")?
            .arg("--home")
            .arg(&home_path)
            .args(["apply", "dotfiles", "--no-prompt", "--target"])
            .arg(root.path())
            .env("XDG_STATE_HOME", state.path())
            .assert()
            .success();
    }
    assert_eq!(
        fs::read_to_string(root.path().join("unrelated.txt"))?,
        "keep me\n"
    );
    assert!(!root.path().join(".git").exists());
    Command::cargo_bin("over")?
        .arg("--home")
        .arg(&home_path)
        .args(["status", "dotfiles", "--verbose", "--target"])
        .arg(root.path())
        .env("XDG_STATE_HOME", state.path())
        .assert()
        .success()
        .stdout(contains("A unrelated.txt").not());
    Command::cargo_bin("over")?
        .arg("--home")
        .arg(&home_path)
        .args(["diff", "dotfiles", "--target"])
        .arg(root.path())
        .env("XDG_STATE_HOME", state.path())
        .assert()
        .success()
        .stdout(contains("keep me").not());
    Ok(())
}

#[rstest]
#[case::no_prompt(&["--no-prompt"], false, "local\n")]
#[case::force(&["--force", "--no-prompt"], true, "original\n")]
#[case::preview(&["--dry-run"], true, "local\n")]
fn virtual_checkout_initial_conflicts_obey_apply_flags(
    #[case] flags: &[&str],
    #[case] success: bool,
    #[case] expected: &str,
) -> TestResult {
    let state = TempDir::new()?;
    let home = TempDir::new()?;
    let home_path = canonical_for_matching(home.path())?;
    setup_checkout_overlay(&home_path, "dotfiles");
    git(&home_path, &["init"]);
    commit_all(&home_path, "initial");
    let root = TempDir::new()?;
    fs::write(root.path().join("file.txt"), "local\n")?;
    fs::write(root.path().join("unrelated"), "keep")?;
    let assertion = Command::cargo_bin("over")?
        .arg("--home")
        .arg(&home_path)
        .args(["apply", "dotfiles", "--target"])
        .arg(root.path())
        .args(flags)
        .env("XDG_STATE_HOME", state.path())
        .assert();
    if success {
        assertion.success();
    } else {
        assertion.failure();
    }
    assert_eq!(fs::read_to_string(root.path().join("file.txt"))?, expected);
    assert_eq!(fs::read_to_string(root.path().join("unrelated"))?, "keep");
    if !flags.contains(&"--force") {
        assert!(!state.path().join("over/virtual_checkout.toml").exists());
    }
    Ok(())
}

#[rstest]
#[case::no_prompt(&["--no-prompt"])]
#[case::force(&["--force", "--no-prompt"])]
fn files_inside_a_repository_the_overlay_does_not_declare_are_skipped_without_failing_the_apply(
    #[case] flags: &[&str],
) -> TestResult {
    let state = TempDir::new()?;
    let home = TempDir::new()?;
    let home_path = canonical_for_matching(home.path())?;
    let overlay = setup_checkout_overlay(&home_path, "dotfiles");
    fs::create_dir_all(overlay.join("clone"))?;
    fs::write(overlay.join("clone/inside.txt"), "overlay\n")?;
    git(&home_path, &["init"]);
    commit_all(&home_path, "initial");
    let root = TempDir::new()?;
    // A clone the user made themselves, which the overlay does not declare.
    fs::create_dir_all(root.path().join("clone"))?;
    git(&root.path().join("clone"), &["init"]);
    fs::write(root.path().join("unrelated"), "keep")?;
    Command::cargo_bin("over")?
        .arg("--home")
        .arg(&home_path)
        .args(["apply", "dotfiles", "--target"])
        .arg(root.path())
        .args(flags)
        .env("XDG_STATE_HOME", state.path())
        .assert()
        .success()
        .stderr(contains("does not declare it"));
    // The files outside the repository are applied; the ones inside it are left alone.
    assert_eq!(
        fs::read_to_string(root.path().join("file.txt"))?,
        "original\n"
    );
    assert!(!root.path().join("clone/inside.txt").exists());
    assert!(root.path().join("clone/.git").is_dir());
    assert_eq!(fs::read_to_string(root.path().join("unrelated"))?, "keep");
    Ok(())
}

#[test]
fn virtual_checkout_status_and_diff_report_local_modification() -> TestResult {
    let xdg_state_home = TempDir::new()?;
    let tmp = TempDir::new()?;
    let canonical_tmp = canonical_for_matching(tmp.path())?;
    setup_checkout_overlay(&canonical_tmp, "dotfiles");
    git(&canonical_tmp, &["init"]);
    commit_all(&canonical_tmp, "initial");

    let root = TempDir::new()?;
    Command::cargo_bin("over")?
        .arg("--home")
        .arg(&canonical_tmp)
        .args(["apply", "dotfiles", "--target"])
        .arg(root.path())
        .env("XDG_STATE_HOME", xdg_state_home.path())
        .assert()
        .success();

    fs::write(root.path().join("file.txt"), "edited\n")?;

    Command::cargo_bin("over")?
        .arg("--home")
        .arg(&canonical_tmp)
        .args(["status", "dotfiles", "--verbose", "--target"])
        .arg(root.path())
        .env("XDG_STATE_HOME", xdg_state_home.path())
        .assert()
        .success()
        .stdout(contains("Fully applied"))
        .stdout(contains("Changes:"))
        .stdout(contains(format!(
            "M {} (unstaged)",
            root.path().join("file.txt").display()
        )));

    Command::cargo_bin("over")?
        .arg("--home")
        .arg(&canonical_tmp)
        .args(["diff", "dotfiles", "--target"])
        .arg(root.path())
        .env("XDG_STATE_HOME", xdg_state_home.path())
        .assert()
        .success()
        .stdout(contains("original"))
        .stdout(contains("edited"));
    Ok(())
}

#[test]
fn virtual_checkout_commit_records_a_commit_in_the_source_repository() -> TestResult {
    let xdg_state_home = TempDir::new()?;
    let tmp = TempDir::new()?;
    let canonical_tmp = canonical_for_matching(tmp.path())?;
    let ov = setup_checkout_overlay(&canonical_tmp, "dotfiles");
    git(&canonical_tmp, &["init"]);
    common::integrate_on_commit(&canonical_tmp);
    commit_all(&canonical_tmp, "initial");

    let root = TempDir::new()?;
    Command::cargo_bin("over")?
        .arg("--home")
        .arg(&canonical_tmp)
        .args(["apply", "dotfiles", "--target"])
        .arg(root.path())
        .env("XDG_STATE_HOME", xdg_state_home.path())
        .assert()
        .success();

    fs::write(root.path().join("file.txt"), "edited\n")?;

    Command::cargo_bin("over")?
        .arg("--home")
        .arg(&canonical_tmp)
        .args(["add", "--overlay", "dotfiles", "--target"])
        .arg(root.path())
        .arg(root.path().join("file.txt"))
        .env("XDG_STATE_HOME", xdg_state_home.path())
        .assert()
        .success();

    Command::cargo_bin("over")?
        .arg("--home")
        .arg(&canonical_tmp)
        .args([
            "commit",
            "dotfiles",
            "--no-prompt",
            "--message",
            "edit file.txt",
        ])
        .env("XDG_STATE_HOME", xdg_state_home.path())
        .assert()
        .success()
        .stdout(contains("committed"));

    // A normal, inspectable commit landed in the source repository.
    let output = std::process::Command::new("git")
        .args(["log", "--oneline", "-1"])
        .current_dir(&ov)
        .output()?;
    assert!(String::from_utf8_lossy(&output.stdout).contains("edit file.txt"));

    // Nothing left to commit now, and status reports clean again.
    Command::cargo_bin("over")?
        .arg("--home")
        .arg(&canonical_tmp)
        .args(["status", "dotfiles", "--target"])
        .arg(root.path())
        .env("XDG_STATE_HOME", xdg_state_home.path())
        .assert()
        .success();
    Ok(())
}

#[test]
fn virtual_checkout_sync_fast_forwards_from_the_source_repository() -> TestResult {
    let xdg_state_home = TempDir::new()?;
    let tmp = TempDir::new()?;
    let canonical_tmp = canonical_for_matching(tmp.path())?;
    let ov = setup_checkout_overlay(&canonical_tmp, "dotfiles");
    git(&canonical_tmp, &["init"]);
    commit_all(&canonical_tmp, "initial");

    let root = TempDir::new()?;
    Command::cargo_bin("over")?
        .arg("--home")
        .arg(&canonical_tmp)
        .args(["apply", "dotfiles", "--target"])
        .arg(root.path())
        .env("XDG_STATE_HOME", xdg_state_home.path())
        .assert()
        .success();

    // The source repository advances directly (e.g. a `git pull` the user
    // ran themselves), with nothing changed at the target.
    fs::write(ov.join("file.txt"), "advanced\n")?;
    commit_all(&canonical_tmp, "advance");

    Command::cargo_bin("over")?
        .arg("--home")
        .arg(&canonical_tmp)
        .args(["sync", "dotfiles", "--no-prompt", "--target"])
        .arg(root.path())
        .env("XDG_STATE_HOME", xdg_state_home.path())
        .assert()
        .success()
        .stdout(contains("fast-forwarded"));

    assert_eq!(
        fs::read_to_string(root.path().join("file.txt"))?,
        "advanced\n"
    );
    Ok(())
}

#[test]
fn virtual_checkout_sync_reports_conflict_without_mutating_either_side() -> TestResult {
    let xdg_state_home = TempDir::new()?;
    let tmp = TempDir::new()?;
    let canonical_tmp = canonical_for_matching(tmp.path())?;
    let ov = setup_checkout_overlay(&canonical_tmp, "dotfiles");
    git(&canonical_tmp, &["init"]);
    commit_all(&canonical_tmp, "initial");

    let root = TempDir::new()?;
    Command::cargo_bin("over")?
        .arg("--home")
        .arg(&canonical_tmp)
        .args(["apply", "dotfiles", "--target"])
        .arg(root.path())
        .env("XDG_STATE_HOME", xdg_state_home.path())
        .assert()
        .success();

    fs::write(root.path().join("file.txt"), "local change\n")?;
    fs::write(ov.join("file.txt"), "source change\n")?;
    commit_all(&canonical_tmp, "advance differently");

    Command::cargo_bin("over")?
        .arg("--home")
        .arg(&canonical_tmp)
        .args(["sync", "dotfiles", "--no-prompt", "--target"])
        .arg(root.path())
        .env("XDG_STATE_HOME", xdg_state_home.path())
        .assert()
        .failure()
        .stdout(contains("conflict"));

    assert_eq!(
        fs::read_to_string(root.path().join("file.txt"))?,
        "local change\n"
    );
    Ok(())
}

#[test]
fn virtual_checkout_log_lists_commits_scoped_to_the_overlay() -> TestResult {
    let xdg_state_home = TempDir::new()?;
    let tmp = TempDir::new()?;
    let canonical_tmp = canonical_for_matching(tmp.path())?;
    setup_checkout_overlay(&canonical_tmp, "dotfiles");
    git(&canonical_tmp, &["init"]);
    commit_all(&canonical_tmp, "initial commit for dotfiles");

    let root = TempDir::new()?;
    Command::cargo_bin("over")?
        .arg("--home")
        .arg(&canonical_tmp)
        .args(["apply", "dotfiles", "--target"])
        .arg(root.path())
        .env("XDG_STATE_HOME", xdg_state_home.path())
        .assert()
        .success();

    Command::cargo_bin("over")?
        .arg("--home")
        .arg(&canonical_tmp)
        .args(["log", "dotfiles", "--target"])
        .arg(root.path())
        .env("XDG_STATE_HOME", xdg_state_home.path())
        .assert()
        .success()
        .stdout(contains("initial commit for dotfiles"));
    Ok(())
}

// HOME isolates the default target on Unix; Windows uses the account's known folder.
#[cfg(unix)]
#[rstest]
#[case::ambiguous(true, true)]
#[case::implicit_non_checkout(false, true)]
#[case::no_context(false, false)]
fn unnamed_log_falls_back_to_repository_history_without_selecting_the_host(
    #[case] ambiguous: bool,
    #[case] contextual: bool,
) -> TestResult {
    let temp = TempDir::new()?;
    let home = temp.path().join("home");
    let source = home.join(".dotfiles");
    fs::create_dir_all(source.join("first"))?;
    fs::write(source.join("over.toml"), "host_overlay = 'first'\n")?;
    let target = if contextual { "~" } else { "~/elsewhere" };
    let mode = if contextual && !ambiguous {
        "symlink"
    } else {
        "checkout"
    };
    fs::write(
        source.join("first/over.toml"),
        format!("target = '{target}'\nmode = '{mode}'\n"),
    )?;
    fs::write(source.join("first/file"), "first")?;
    if ambiguous {
        fs::create_dir_all(source.join("second"))?;
        fs::write(
            source.join("second/over.toml"),
            "target = '~'\nmode = 'checkout'\n",
        )?;
        fs::write(source.join("second/file"), "second")?;
    }
    git(&source, &["init"]);
    commit_all(&source, "overlay history");
    fs::write(source.join("README.md"), "outside every overlay")?;
    commit_all(&source, "repository-wide history");
    let index = fs::read(source.join(".git/index"))?;
    let unrelated = temp.path().join("unrelated");
    fs::create_dir(&unrelated)?;
    for cwd in [&source, if contextual { &home } else { &unrelated }] {
        Command::cargo_bin("over")?
            .current_dir(cwd)
            .env("HOME", &home)
            .env_remove("OVER_TARGET")
            .env("XDG_STATE_HOME", temp.path().join("state"))
            .env("XDG_CACHE_HOME", temp.path().join("cache"))
            .arg("--home")
            .arg(&source)
            .arg("log")
            .assert()
            .success()
            .stdout(contains("repository-wide history"))
            .stdout(contains("overlay history"));
    }
    assert_eq!(fs::read(source.join(".git/index"))?, index);
    assert!(!temp.path().join("state").exists());
    Ok(())
}

#[test]
fn log_accepts_a_revision_that_matches_an_ordinary_source_filename() -> TestResult {
    let home = TempDir::new()?;
    let cwd = TempDir::new()?;
    let state = TempDir::new()?;
    git(home.path(), &["init"]);
    fs::write(home.path().join("release"), "ordinary file\n")?;
    commit_all(home.path(), "release base");
    git(home.path(), &["tag", "release"]);
    fs::write(home.path().join("release"), "later content\n")?;
    commit_all(home.path(), "after release");

    Command::cargo_bin("over")?
        .current_dir(cwd.path())
        .arg("--home")
        .arg(home.path())
        .args(["log", "release", "--target"])
        .arg(cwd.path())
        .env("XDG_STATE_HOME", state.path())
        .assert()
        .success()
        .stdout(contains("release base"))
        .stdout(contains("after release").not());
    Ok(())
}

#[test]
fn log_resolves_revisions_in_the_overlay_repository_and_keeps_piped_output_plain() -> TestResult {
    let tmp = TempDir::new()?;
    let home = canonical_for_matching(tmp.path())?;
    setup_checkout_overlay(&home, "dotfiles");
    git(&home, &["init"]);
    commit_all(&home, "home history");
    git(&home, &["branch", "log-base"]);
    let source = home.join("dotfiles");
    git(&source, &["init"]);
    commit_all(&source, "source base");
    git(&source, &["branch", "log-base"]);
    fs::write(source.join("file.txt"), "updated\n")?;
    commit_all(&source, "source update");
    let root = TempDir::new()?;
    let state = TempDir::new()?;
    for no_color in [false, true] {
        let mut command = Command::cargo_bin("over")?;
        command
            .arg("--home")
            .arg(&home)
            .args(["log", "--overlay", "dotfiles", "log-base", "--target"])
            .arg(root.path())
            .env("XDG_STATE_HOME", state.path())
            .env("CLICOLOR_FORCE", "1");
        if no_color {
            command.env("NO_COLOR", "1");
        }
        let output = command.assert().success().get_output().stdout.clone();
        let output = String::from_utf8(output)?;
        assert!(output.contains("source update"));
        assert!(!output.contains("source base"));
        assert!(!output.contains("home history"));
        assert!(!output.contains('\x1b'));
    }
    Command::cargo_bin("over")?
        .arg("--home")
        .arg(&home)
        .args(["log", "--overlay", "dotfiles", "missing", "--target"])
        .arg(root.path())
        .env("XDG_STATE_HOME", state.path())
        .assert()
        .failure()
        .stdout(predicates::str::is_empty())
        .stderr(contains("invalid or unsupported revision 'missing'"));
    Ok(())
}

#[test]
fn log_includes_deleted_source_templates_without_rendering_them() -> TestResult {
    let temp = TempDir::new()?;
    let source = temp.path().join("source");
    let target = temp.path().join("target");
    fs::create_dir_all(source.join("overlay"))?;
    fs::write(
        source.join("overlay/over.toml"),
        "mode = 'checkout'\n[[rules]]\npath = '*.tmpl'\ntemplate = true\nstrip_extension = true\n",
    )?;
    fs::write(
        source.join("overlay/settings.tmpl"),
        "{{ unavailable_value }}",
    )?;
    git(&source, &["init"]);
    commit_all(&source, "add source template");
    fs::remove_file(source.join("overlay/settings.tmpl"))?;
    commit_all(&source, "delete source template");
    fs::write(source.join("README.md"), "outside")?;
    commit_all(&source, "unrelated collection change");
    Command::cargo_bin("over")?
        .current_dir(&source)
        .arg("--home")
        .arg(&source)
        .args(["log", "overlay", "--target"])
        .arg(&target)
        .env("XDG_STATE_HOME", temp.path().join("state"))
        .assert()
        .success()
        .stdout(contains("add source template"))
        .stdout(contains("delete source template"))
        .stdout(contains("unrelated collection change").not());
    Ok(())
}

#[test]
fn log_falls_back_when_two_mapping_rules_explain_the_same_context() -> TestResult {
    let temp = TempDir::new()?;
    let source = temp.path().join("source");
    let target = temp.path().join("target");
    fs::create_dir_all(source.join("overlay/first"))?;
    fs::create_dir_all(source.join("overlay/second"))?;
    fs::create_dir_all(target.join("shared"))?;
    fs::write(
        source.join("overlay/over.toml"),
        "mode = 'checkout'\n[[rules]]\npath = 'first'\ntarget = '~/shared'\n[[rules]]\npath = 'second'\ntarget = '~/shared'\n",
    )?;
    git(&source, &["init"]);
    commit_all(&source, "overlay history");
    fs::write(source.join("README.md"), "outside")?;
    commit_all(&source, "repository-wide history");
    Command::cargo_bin("over")?
        .current_dir(target.join("shared"))
        .arg("--home")
        .arg(&source)
        .args(["log", "--target"])
        .arg(&target)
        .env("XDG_STATE_HOME", temp.path().join("state"))
        .assert()
        .success()
        .stdout(contains("repository-wide history"));
    Ok(())
}

#[test]
fn virtual_checkout_unapply_removes_only_when_clean() -> TestResult {
    let xdg_state_home = TempDir::new()?;
    let tmp = TempDir::new()?;
    let canonical_tmp = canonical_for_matching(tmp.path())?;
    setup_checkout_overlay(&canonical_tmp, "dotfiles");
    git(&canonical_tmp, &["init"]);
    commit_all(&canonical_tmp, "initial");

    let root = TempDir::new()?;
    Command::cargo_bin("over")?
        .arg("--home")
        .arg(&canonical_tmp)
        .args(["apply", "dotfiles", "--target"])
        .arg(root.path())
        .env("XDG_STATE_HOME", xdg_state_home.path())
        .assert()
        .success();

    // Dirty: must be left untouched.
    fs::write(root.path().join("file.txt"), "dirty\n")?;
    Command::cargo_bin("over")?
        .arg("--home")
        .arg(&canonical_tmp)
        .args(["unapply", "dotfiles", "--yes", "--target"])
        .arg(root.path())
        .env("XDG_STATE_HOME", xdg_state_home.path())
        .assert()
        .failure();
    assert!(root.path().join("file.txt").exists());

    // Clean again: safe to remove.
    fs::write(root.path().join("file.txt"), "original\n")?;
    Command::cargo_bin("over")?
        .arg("--home")
        .arg(&canonical_tmp)
        .args(["unapply", "dotfiles", "--yes", "--target"])
        .arg(root.path())
        .env("XDG_STATE_HOME", xdg_state_home.path())
        .assert()
        .success();
    assert!(!root.path().join("file.txt").exists());
    Ok(())
}

#[rstest]
#[case::environment(false)]
#[case::flag(true)]
fn over_git_commands_resolve_targets_under_the_selected_root(#[case] flag: bool) -> TestResult {
    let tmp = TempDir::new()?;
    let source = tmp.path().join("source");
    let root = canonical_for_matching(tmp.path())?.join("root");
    fs::create_dir_all(source.join("ov"))?;
    fs::write(source.join("ov/over.toml"), "target = '~'\n")?;
    let repo = root.join("repo");
    fs::create_dir_all(&repo)?;
    git2::Repository::init(&repo)?;

    // `HOME` points elsewhere, so only the selected root can contain the repository.
    // `git mount` is not run: it asks about whatever Git settings the machine provides,
    // such as `core.autocrlf` on Windows.
    let status = || -> Result<(), Box<dyn Error>> {
        let mut command = Command::cargo_bin("over")?;
        command
            .env("HOME", tmp.path().join("home"))
            .env_remove("OVER_TARGET")
            .env("XDG_STATE_HOME", tmp.path().join("state"))
            .current_dir(&repo)
            .arg("--home")
            .arg(&source)
            .args(["git", "status"]);
        if flag {
            command.arg("--target").arg(&root);
        } else {
            command.env("OVER_TARGET", &root);
        }
        command.assert().success();
        Ok(())
    };
    // Inferred first, then read from the association.
    status()?;
    git2::Repository::open(&repo)?
        .config()?
        .set_str("over.overlay", "ov")?;
    status()
}

#[test]
fn a_quoted_tilde_in_a_target_variable_means_the_home_directory() -> TestResult {
    let tmp = TempDir::new()?;
    let source = tmp.path().join("source");
    let home = tmp.path().join("home");
    fs::create_dir_all(source.join("ov"))?;
    fs::create_dir_all(&home)?;
    fs::write(source.join("ov/over.toml"), "target = '~'\n")?;
    fs::write(source.join("ov/file"), "content")?;

    // Windows resolves the home directory through other means than these variables.
    if cfg!(unix) {
        Command::cargo_bin("over")?
            .env("HOME", &home)
            .env("OVER_HOME", &source)
            .env("OVER_TARGET", "~/selected")
            .env("XDG_STATE_HOME", tmp.path().join("state"))
            .current_dir(tmp.path())
            .args(["apply", "ov", "--no-prompt"])
            .assert()
            .success();
        assert!(home.join("selected/file").is_symlink());
    }
    Ok(())
}

#[test]
fn unapplying_twice_does_not_ask_to_confirm_removing_nothing() -> TestResult {
    let tmp = TempDir::new()?;
    let source = tmp.path().join("source");
    let target = tmp.path().join("target");
    fs::create_dir_all(source.join("ov"))?;
    fs::create_dir_all(&target)?;
    fs::write(source.join("ov/over.toml"), "target = '~'\n")?;
    fs::write(source.join("ov/file"), "content")?;
    let command = |verb: &str| -> Result<Command, Box<dyn Error>> {
        let mut command = Command::cargo_bin("over")?;
        command
            .env("XDG_STATE_HOME", tmp.path().join("state"))
            .arg("--home")
            .arg(&source)
            .args([verb, "ov", "--target"])
            .arg(&target);
        Ok(command)
    };
    command("apply")?.arg("--no-prompt").assert().success();
    command("unapply")?.arg("--yes").assert().success();

    // Neither `--yes` nor a terminal to ask on.
    command("unapply")?.assert().success();
    Ok(())
}

/// `status` calls this drift "modified", so `diff` has to show what differs.
#[cfg(unix)]
#[rstest]
#[case::links("symlink")]
#[case::checkout("checkout")]
fn diff_reports_the_ownership_drift_that_status_reports(#[case] mode: &str) -> TestResult {
    use std::os::unix::fs::MetadataExt;

    let temp = TempDir::new()?;
    let repository = temp.path().join("repo");
    let home = temp.path().join("home");
    let state = temp.path().join("state");
    fs::create_dir_all(repository.join("ov"))?;
    fs::create_dir(&home)?;
    let group = fs::metadata(&home)?.gid();
    fs::write(
        repository.join("ov/over.toml"),
        format!("target = '~'\nmode = '{mode}'\npermissions = {{ group = '{group}' }}\n"),
    )?;
    fs::write(repository.join("ov/file"), "content")?;
    common::commit_all(&git2::Repository::init(&repository)?, "source");
    let over = |command: &str| {
        let mut over = Command::cargo_bin("over").unwrap();
        over.arg("--home")
            .arg(&repository)
            .args([command, "ov", "--target"])
            .arg(&home)
            .env("XDG_STATE_HOME", &state);
        over
    };
    over("apply").assert().success();

    // Only an account with a second group can give a file away without privileges.
    let mut groups = [0; 256];
    // SAFETY: the length passed matches the buffer.
    let count = unsafe { libc::getgroups(groups.len() as i32, groups.as_mut_ptr()) };
    let Some(other) = groups[..count.max(0) as usize]
        .iter()
        .copied()
        .find(|other| *other != group)
    else {
        eprintln!("skipped: no second group to drift to");
        return Ok(());
    };
    std::os::unix::fs::lchown(home.join("file"), None, Some(other))?;

    over("status").assert().stdout(contains("Modified"));
    over("diff")
        .assert()
        .success()
        .stderr(contains(format!("group={other}")).and(contains(format!("group={group}"))));
    Ok(())
}

/// Discovery lists only innermost directories; applying a parent by name is still valid.
#[rstest]
#[case::parent("a")]
#[case::repository_root(".")]
fn status_without_operands_reports_an_applied_overlay_that_discovery_omits(
    #[case] name: &str,
) -> TestResult {
    let temp = TempDir::new()?;
    let repository = temp.path().join("repo");
    let home = temp.path().join("home");
    fs::create_dir_all(repository.join("a/b"))?;
    fs::create_dir(&home)?;
    fs::write(repository.join("a/over.toml"), "target = '~'")?;
    fs::write(repository.join("a/file"), "content")?;
    fs::write(repository.join("a/b/over.toml"), "target = '~/other'")?;
    let over = |args: &[&str]| {
        let mut over = Command::cargo_bin("over").unwrap();
        over.current_dir(temp.path())
            .arg("--home")
            .arg(&repository)
            .args(args)
            .arg("--target")
            .arg(&home)
            .env("XDG_STATE_HOME", temp.path().join("state"));
        over
    };
    over(&["apply", name]).assert().success();

    over(&["status"])
        .assert()
        .success()
        .stdout(contains(format!("─→ {name}\n")));
    Ok(())
}

/// Git's directory holds no overlay, although it is a directory in the repository.
#[rstest]
#[case::apply("apply")]
#[case::status("status")]
#[case::show("show")]
fn the_git_directory_is_not_an_overlay(#[case] command: &str) -> TestResult {
    let temp = TempDir::new()?;
    let repository = temp.path().join("repo");
    fs::create_dir_all(repository.join(".git/hooks"))?;

    Command::cargo_bin("over")?
        .current_dir(temp.path())
        .arg("--home")
        .arg(&repository)
        .args([command, ".git"])
        .env("XDG_STATE_HOME", temp.path().join("state"))
        .assert()
        .failure()
        .stderr(contains("not an overlay"));
    Ok(())
}

/// The expected overlay is reported as not applied; what stands in the way of applying it
/// can belong to an overlay it uses.
#[rstest]
#[case::nothing_in_the_way(false)]
#[case::conflict_in_a_dependency(true)]
fn doctor_reports_a_conflict_below_an_overlay_that_is_not_applied_yet(
    #[case] conflict: bool,
) -> TestResult {
    let temp = TempDir::new()?;
    let repository = temp.path().join("repo");
    let home = temp.path().join("home");
    fs::create_dir_all(repository.join("h"))?;
    fs::create_dir_all(repository.join("x"))?;
    fs::create_dir(&home)?;
    fs::write(repository.join("over.toml"), "host_overlay = 'h'\n")?;
    fs::write(
        repository.join("h/over.toml"),
        "target = '~'\nuses = ['x']\n",
    )?;
    fs::write(repository.join("x/over.toml"), "target = '~'\n")?;
    fs::write(repository.join("x/file"), "content")?;
    git2::Repository::init(&repository)?;
    if conflict {
        fs::write(home.join("file"), "foreign")?;
    }

    let assert = Command::cargo_bin("over")?
        .current_dir(temp.path())
        .arg("--home")
        .arg(&repository)
        .args(["doctor", "--target"])
        .arg(&home)
        .env("XDG_STATE_HOME", temp.path().join("state"))
        .assert()
        .failure()
        .stdout(contains("h:"));
    let output = String::from_utf8(assert.get_output().stdout.clone())?;
    assert_eq!(output.contains("x:"), conflict, "{output}");
    Ok(())
}

/// `status` calls a link through another spelling of the repository a conflict, so the Git
/// view must not call it managed.
#[cfg(unix)]
#[rstest]
#[case::exact_source("repo", true)]
#[case::through_an_alias("alias", false)]
fn git_status_counts_only_links_that_name_the_overlay_source(
    #[case] via: &str,
    #[case] managed: bool,
) -> TestResult {
    let temp = TempDir::new()?;
    let repository = temp.path().join("repo");
    let project = temp.path().join("home/project");
    fs::create_dir_all(repository.join("ov"))?;
    fs::create_dir_all(&project)?;
    fs::write(repository.join("ov/over.toml"), "target = '~/project'")?;
    fs::write(repository.join("ov/file"), "content")?;
    std::os::unix::fs::symlink(&repository, temp.path().join("alias"))?;
    std::os::unix::fs::symlink(temp.path().join(via).join("ov/file"), project.join("file"))?;
    git2::Repository::init(&project)?
        .config()?
        .set_str("over.overlay", "ov")?;

    let assert = Command::cargo_bin("over")?
        .current_dir(&project)
        .arg("--home")
        .arg(&repository)
        .args(["git", "status", "--target"])
        .arg(temp.path().join("home"))
        .env("XDG_STATE_HOME", temp.path().join("state"))
        .assert()
        .success();
    let printed = assert.get_output();
    let output = String::from_utf8([&printed.stdout[..], &printed.stderr[..]].concat())?;
    assert_eq!(output.contains("Managed files"), managed, "{output}");
    assert_eq!(output.contains("not applied"), !managed, "{output}");
    Ok(())
}

#[test]
fn a_new_overlay_takes_no_files_from_its_target_without_a_terminal() {
    let home = tempfile::tempdir().unwrap();
    let target = tempfile::tempdir().unwrap();
    std::fs::write(target.path().join("file"), "kept").unwrap();

    assert_cmd::Command::cargo_bin("over")
        .unwrap()
        .arg("--home")
        .arg(home.path())
        .args(["new", "app"])
        .arg(target.path())
        .assert()
        .success();

    assert_eq!(
        std::fs::read_to_string(target.path().join("file")).unwrap(),
        "kept"
    );
    assert!(!home.path().join("app/file").exists());
}

#[rstest]
#[case::toml_then_yaml("over.toml", "yaml")]
#[case::yml_then_yaml("over.yml", "yaml")]
#[case::yaml_then_toml("over.yaml", "toml")]
fn new_never_adds_a_second_descriptor(#[case] existing: &str, #[case] format: &str) {
    let home = tempfile::tempdir().unwrap();
    let overlay = home.path().join("app");
    std::fs::create_dir_all(&overlay).unwrap();
    std::fs::write(overlay.join(existing), "").unwrap();

    assert_cmd::Command::cargo_bin("over")
        .unwrap()
        .arg("--home")
        .arg(home.path())
        .args(["new", "app", "~", "--force", "--format", format])
        .assert()
        .failure()
        .stderr(contains(existing));

    assert_eq!(std::fs::read_dir(&overlay).unwrap().count(), 1);
}
