use std::fs;
use std::path::Path;

use assert_cmd::Command;
use tempfile::TempDir;

fn command(source: &Path, target: &Path) -> Command {
    let mut command = Command::cargo_bin("over").unwrap();
    command
        .env("NO_COLOR", "1")
        .env_remove("RUST_LOG")
        .arg("--home")
        .arg(source)
        .arg("status")
        .arg("--target")
        .arg(target);
    command
}

#[test]
fn diagnostic_logging_appends_summaries_without_changing_terminal_output() {
    let temp = TempDir::new().unwrap();
    let source = temp.path().join("source");
    let target = temp.path().join("target");
    let log = temp.path().join("diagnostic.log");
    fs::create_dir_all(source.join("selected")).unwrap();
    fs::create_dir_all(&target).unwrap();
    fs::write(source.join("selected/over.toml"), "target = '~'\n").unwrap();

    let plain = command(&source, &target).arg("selected").output().unwrap();
    let recorded = command(&source, &target)
        .arg("selected")
        .arg("--log-file")
        .arg(&log)
        .output()
        .unwrap();
    assert!(plain.status.success());
    assert!(recorded.status.success());
    assert_eq!(plain.stdout, recorded.stdout);
    assert_eq!(plain.stderr, recorded.stderr);
    command(&source, &target)
        .arg("selected")
        .arg("--log-file")
        .arg(&log)
        .assert()
        .success();
    let content = fs::read_to_string(&log).unwrap();
    assert_eq!(content.matches("run start command=status").count(), 2);
    assert_eq!(
        content
            .matches("status summary overlays=1 failed=0")
            .count(),
        2
    );
    assert_eq!(
        content
            .matches("run end command=status outcome=success")
            .count(),
        2
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(fs::metadata(log).unwrap().permissions().mode() & 0o077, 0);
    }
}

#[test]
fn a_failure_is_recorded_with_its_command_line_and_error_chain() {
    let temp = TempDir::new().unwrap();
    let log = temp.path().join("diagnostic.log");
    // The overlay does not exist, so the run fails with a known error.
    command(temp.path(), temp.path())
        .arg("missing-overlay")
        .arg("--log-file")
        .arg(&log)
        .assert()
        .failure();
    let content = fs::read_to_string(log).unwrap();
    assert!(content.contains("run start command=status"), "{content}");
    assert!(content.contains("command line: over --home"), "{content}");
    assert!(content.contains("missing-overlay"), "{content}");
    assert!(content.contains("error: "), "{content}");
    assert!(
        content.contains("run end command=status outcome=failure"),
        "{content}"
    );
    // ANSI styling is for terminals only.
    assert!(!content.contains('\u{1b}'), "{content}");
}

#[test]
fn credential_commands_do_not_record_their_arguments() {
    let temp = TempDir::new().unwrap();
    let log = temp.path().join("diagnostic.log");
    let secret = "PASSWORD-decrypted-private-key-sentinel";
    Command::cargo_bin("over")
        .unwrap()
        .env("NO_COLOR", "1")
        .arg("--home")
        .arg(temp.path())
        .arg("--log-file")
        .arg(&log)
        .arg("unlock")
        .arg("--user")
        .arg(secret)
        .assert()
        .failure();
    let content = fs::read_to_string(log).unwrap();
    let line = content
        .lines()
        .find(|line| line.contains("command line:"))
        .expect("the command line is recorded");
    assert!(line.contains("unlock (arguments omitted)"), "{line}");
    assert!(!line.contains(secret), "{line}");
}

#[test]
fn apply_logs_selected_operation_milestones() {
    let temp = TempDir::new().unwrap();
    let source = temp.path().join("source");
    let target = temp.path().join("target");
    let log = temp.path().join("diagnostic.log");
    fs::create_dir_all(source.join("selected")).unwrap();
    fs::create_dir_all(&target).unwrap();
    fs::write(source.join("selected/over.toml"), "target = '~'\n").unwrap();
    Command::cargo_bin("over")
        .unwrap()
        .env("NO_COLOR", "1")
        .env("XDG_STATE_HOME", temp.path().join("state"))
        .arg("--home")
        .arg(&source)
        .arg("--log-file")
        .arg(&log)
        .arg("apply")
        .arg("selected")
        .arg("--target")
        .arg(&target)
        .arg("--dry-run")
        .assert()
        .success();
    let content = fs::read_to_string(log).unwrap();
    assert!(content.contains("apply preparation dry_run=true"));
    assert!(content.contains("apply execution overlays=1"));
    assert!(content.contains("run end command=apply outcome=success"));
    // Debug events reach the file although --debug was not passed.
    assert!(content.contains("resolved overlays"), "{content}");
    assert!(content.contains("planned steps"), "{content}");
    assert!(content.contains("overlay applied"), "{content}");
}

#[test]
fn a_failed_apply_names_the_overlays_and_the_error() {
    let temp = TempDir::new().unwrap();
    let source = temp.path().join("source");
    let target = temp.path().join("target");
    let log = temp.path().join("diagnostic.log");
    fs::create_dir_all(source.join("selected")).unwrap();
    fs::create_dir_all(&target).unwrap();
    fs::write(source.join("selected/over.toml"), "target = '~'\n").unwrap();
    let output = Command::cargo_bin("over")
        .unwrap()
        .env("NO_COLOR", "1")
        .env("XDG_STATE_HOME", temp.path().join("state"))
        .arg("--home")
        .arg(&source)
        .arg("--log-file")
        .arg(&log)
        .arg("apply")
        .arg("selected")
        .arg("absent")
        .arg("--target")
        .arg(&target)
        .output()
        .unwrap();
    assert!(!output.status.success());
    let content = fs::read_to_string(log).unwrap();
    assert!(content.contains("command line: over --home"), "{content}");
    assert!(content.contains("absent"), "{content}");
    assert!(content.contains("error: "), "{content}");
    assert!(
        content.contains("run end command=apply outcome=failure"),
        "{content}"
    );
}

#[test]
fn terminal_output_is_unchanged_by_the_richer_log() {
    let temp = TempDir::new().unwrap();
    let source = temp.path().join("source");
    let target = temp.path().join("target");
    let log = temp.path().join("diagnostic.log");
    fs::create_dir_all(source.join("selected")).unwrap();
    fs::create_dir_all(&target).unwrap();
    fs::write(source.join("selected/over.toml"), "target = '~'\n").unwrap();
    let run = |with_log: bool| {
        let mut command = Command::cargo_bin("over").unwrap();
        command
            .env("NO_COLOR", "1")
            .env_remove("RUST_LOG")
            .env("XDG_STATE_HOME", temp.path().join("state"))
            .arg("--home")
            .arg(&source);
        if with_log {
            command.arg("--log-file").arg(&log);
        }
        command
            .arg("apply")
            .arg("selected")
            .arg("--target")
            .arg(&target)
            .arg("--dry-run")
            .output()
            .unwrap()
    };
    let plain = run(false);
    let recorded = run(true);
    assert_eq!(plain.stdout, recorded.stdout);
    assert_eq!(plain.stderr, recorded.stderr);
}

#[test]
fn an_unopenable_log_fails_before_the_operation() {
    let temp = TempDir::new().unwrap();
    let output = command(temp.path(), temp.path())
        .arg("--log-file")
        .arg(temp.path().join("missing/log"))
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("could not open diagnostic log"));
    assert!(output.stdout.is_empty());
}

#[cfg(unix)]
#[test]
fn unsafe_existing_files_and_symbolic_links_are_rejected() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let temp = TempDir::new().unwrap();
    let file = temp.path().join("existing");
    fs::write(&file, "keep").unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
    command(temp.path(), temp.path())
        .arg("--log-file")
        .arg(&file)
        .assert()
        .failure();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
    let link = temp.path().join("link");
    symlink(&file, &link).unwrap();
    command(temp.path(), temp.path())
        .arg("--log-file")
        .arg(&link)
        .assert()
        .failure();
    assert_eq!(fs::read_to_string(file).unwrap(), "keep");
}

#[test]
fn a_command_records_its_debug_messages_without_the_debug_flag() {
    let temp = TempDir::new().unwrap();
    let log = temp.path().join("diagnostic.log");
    fs::create_dir(temp.path().join("selected")).unwrap();
    command(temp.path(), temp.path())
        .arg("selected")
        .arg("--log-file")
        .arg(&log)
        .assert()
        .success();
    let content = fs::read_to_string(log).unwrap();
    // `status` records its arguments at debug level when it starts.
    assert!(content.contains("CLI args"), "{content}");
}
