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
fn failures_are_recorded_without_copying_secret_arguments_or_errors() {
    let temp = TempDir::new().unwrap();
    let log = temp.path().join("diagnostic.log");
    let secret = "PASSWORD-decrypted-private-key-sentinel";
    command(temp.path(), temp.path())
        .arg(secret)
        .arg("--debug")
        .arg("--log-file")
        .arg(&log)
        .assert()
        .failure();
    let content = fs::read_to_string(log).unwrap();
    assert!(content.contains("run end command=status outcome=failure"));
    assert!(!content.contains(secret));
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
