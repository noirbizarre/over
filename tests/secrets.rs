use std::fs;
use std::path::Path;

use assert_cmd::Command;
use predicates::prelude::*;
use tempfile::TempDir;

const VALUE: &[u8] = b"secret-value-sentinel\0\n";
const PASSPHRASE: &str = "secret-passphrase-sentinel";

#[test]
fn historical_json_batches_preserve_strings_and_fail_without_a_prefix() {
    let home = TempDir::new().unwrap();
    for (name, value) in [
        ("first", VALUE),
        ("second", "héllo\n".as_bytes()),
        ("binary", b"\xff".as_slice()),
    ] {
        command(home.path())
            .args(["add", name])
            .write_stdin(value)
            .assert()
            .success();
    }
    let output = command(home.path())
        .args(["get", "first", "second", "first", "--json"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&output).unwrap(),
        serde_json::json!({"first": std::str::from_utf8(VALUE).unwrap(), "second": "héllo\n"})
    );
    for last in ["missing", "binary"] {
        command(home.path())
            .args(["get", "first", last, "--json"])
            .assert()
            .failure()
            .stdout("");
    }
}

#[test]
fn historical_secret_renames_preserve_ciphertext_and_reject_occupied_names() {
    let home = TempDir::new().unwrap();
    command(home.path())
        .args(["add", "token"])
        .write_stdin(VALUE)
        .assert()
        .success();
    let original = fs::read(home.path().join(".over/secrets/token.age")).unwrap();
    for (old, new) in [
        ("token", "renamed"),
        ("renamed", "Renamed"),
        ("Renamed", "renamed"),
        ("renamed", "renamed"),
    ] {
        command(home.path())
            .args(["rename", old, new])
            .assert()
            .success()
            .stdout("");
        assert_eq!(
            fs::read(home.path().join(format!(".over/secrets/{new}.age"))).unwrap(),
            original
        );
        command(home.path())
            .args(["get", new])
            .assert()
            .success()
            .stdout(VALUE);
    }
    command(home.path())
        .args(["add", "occupied"])
        .write_stdin("other")
        .assert()
        .success();
    command(home.path())
        .args(["rename", "renamed", "occupied"])
        .assert()
        .failure();
    command(home.path())
        .args(["rename", "renamed", "elsewhere"])
        .env("OVER_SECRET", "wrong")
        .assert()
        .failure()
        .stdout("");
    assert_eq!(
        fs::read(home.path().join(".over/secrets/renamed.age")).unwrap(),
        original
    );
}

#[test]
fn secret_plaintext_preserves_literal_home_paths_and_binary_bytes() {
    let repo = TempDir::new().unwrap();
    let path = dirs::home_dir()
        .unwrap()
        .join("literal/secret")
        .display()
        .to_string();
    let value = format!("{path}\0\n").into_bytes();
    command(repo.path())
        .args(["add", "path"])
        .write_stdin(value.clone())
        .assert()
        .success();
    command(repo.path())
        .args(["get", "path"])
        .assert()
        .success()
        .stdout(value);
}

fn command(home: &Path) -> Command {
    let mut command = Command::cargo_bin("over").unwrap();
    command
        .args(["--home"])
        .arg(home)
        .arg("secret")
        .env("OVER_SECRET", PASSPHRASE)
        .env("NO_COLOR", "1");
    command
}

#[test]
fn named_secrets_round_trip_replace_and_remove_without_disclosing_values() {
    let home = TempDir::new().unwrap();
    command(home.path())
        .args(["list"])
        .env_remove("OVER_SECRET")
        .assert()
        .success()
        .stdout("");
    assert!(!home.path().join(".over").exists());
    command(home.path())
        .args(["add", "token"])
        .write_stdin(VALUE)
        .assert()
        .success()
        .stdout("");
    let path = home.path().join(".over/secrets/token.age");
    let original = fs::read(&path).unwrap();
    assert!(original.starts_with(b"age-encryption.org/v1\n"));
    assert!(!original.windows(VALUE.len()).any(|bytes| bytes == VALUE));
    command(home.path())
        .args(["list"])
        .env_remove("OVER_SECRET")
        .assert()
        .success()
        .stdout("token\n");
    command(home.path())
        .args(["get", "token"])
        .assert()
        .success()
        .stdout(VALUE);
    command(home.path())
        .args(["add", "token"])
        .write_stdin("replacement")
        .assert()
        .failure()
        .stderr(predicate::str::contains("--replace"));
    assert_eq!(fs::read(&path).unwrap(), original);
    command(home.path())
        .args(["add", "token", "--replace"])
        .write_stdin("replacement")
        .assert()
        .success();
    command(home.path())
        .args(["get", "token"])
        .assert()
        .success()
        .stdout("replacement");
    command(home.path())
        .args(["remove", "token", "--yes"])
        .env_remove("OVER_SECRET")
        .assert()
        .success();
    assert!(!path.exists());
}

#[cfg(unix)]
#[rstest::rstest]
fn historical_reads_identify_the_secret_in_the_password_prompt(#[values(false, true)] color: bool) {
    let home = TempDir::new().unwrap();
    command(home.path())
        .args(["add", "token"])
        .write_stdin(VALUE)
        .assert()
        .success();
    let mut process = std::process::Command::new("python3");
    process
        .args(["-c", include_str!("fixtures/age-pty.py")])
        .arg(serde_json::to_string(&[("Age passphrase", format!("{PASSPHRASE}\n"))]).unwrap())
        .arg(assert_cmd::cargo::cargo_bin!("over"))
        .arg("--home")
        .arg(home.path())
        .args(["secret", "get", "token"])
        .env_remove("OVER_SECRET")
        .env("OVER_TEST_PTY_SPLIT_STDOUT", "1");
    if color {
        process.env_remove("NO_COLOR").env("CLICOLOR_FORCE", "1");
    } else {
        process.env("NO_COLOR", "1").env_remove("CLICOLOR_FORCE");
    }
    let output = process.output().unwrap();
    let diagnostics = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{diagnostics}");
    assert_eq!(output.stdout, VALUE);
    assert!(console::strip_ansi_codes(&diagnostics).contains("Age passphrase (secret token)"));
    assert_eq!(
        diagnostics.contains("\x1b[33mtoken\x1b[0m"),
        color,
        "{diagnostics}"
    );
    assert!(!diagnostics.contains(PASSPHRASE));
}

#[cfg(unix)]
#[test]
fn interactive_secret_input_identifies_the_secret_without_echoing_its_value() {
    let home = TempDir::new().unwrap();
    let output = std::process::Command::new("python3")
        .args(["-c", include_str!("fixtures/age-pty.py")])
        .arg(serde_json::to_string(&[("Secret value for token", "value-sentinel\n")]).unwrap())
        .arg(assert_cmd::cargo::cargo_bin!("over"))
        .arg("--home")
        .arg(home.path())
        .args(["secret", "add", "token"])
        .env("OVER_SECRET", PASSPHRASE)
        .env("NO_COLOR", "1")
        .output()
        .unwrap();
    let transcript = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "{output:?}");
    assert!(transcript.contains("Secret value for token · ***"));
    assert!(!transcript.contains("value-sentinel"));
    assert!(!transcript.contains("[hidden]"));
    command(home.path())
        .args(["get", "token"])
        .assert()
        .success()
        .stdout("value-sentinel");
}

#[test]
fn repositories_are_isolated_and_wrong_credentials_release_no_plaintext() {
    let first = TempDir::new().unwrap();
    let second = TempDir::new().unwrap();
    command(first.path())
        .args(["add", "token"])
        .write_stdin(VALUE)
        .assert()
        .success();
    command(second.path())
        .args(["list"])
        .assert()
        .success()
        .stdout("");
    command(second.path())
        .args(["get", "token"])
        .assert()
        .failure()
        .stdout("");
    let output = command(first.path())
        .args(["get", "token"])
        .env("OVER_SECRET", "wrong")
        .assert()
        .failure()
        .stdout("")
        .get_output()
        .clone();
    let diagnostics = String::from_utf8_lossy(&output.stderr);
    assert!(!diagnostics.contains("sentinel"));
    command(first.path())
        .args(["get", "token"])
        .env_remove("OVER_SECRET")
        .assert()
        .failure()
        .stdout("")
        .stderr(predicate::str::contains("OVER_SECRET"));
    command(first.path())
        .args(["get", "token"])
        .env("OVER_SECRET", "")
        .assert()
        .failure()
        .stdout("")
        .stderr(predicate::str::contains("OVER_SECRET"));
}

#[rstest::rstest]
#[case("../escape")]
#[case("/absolute")]
#[case("a/b")]
#[case("a\\b")]
#[case("a.age")]
#[case("CON")]
#[case("LPT1")]
#[case("")]
fn invalid_names_are_rejected_before_input_or_storage(#[case] name: &str) {
    let home = TempDir::new().unwrap();
    command(home.path())
        .args(["add", name])
        .write_stdin(VALUE)
        .assert()
        .failure()
        .stderr(predicate::str::contains("invalid secret name"));
    assert!(!home.path().join(".over").exists());
}

#[test]
fn failed_replacement_keeps_the_original_ciphertext_and_debug_output_is_redacted() {
    let home = TempDir::new().unwrap();
    command(home.path())
        .args(["add", "token"])
        .write_stdin(VALUE)
        .assert()
        .success();
    let path = home.path().join(".over/secrets/token.age");
    let original = fs::read(&path).unwrap();
    command(home.path())
        .args(["--debug", "add", "token", "--replace"])
        .env_remove("OVER_SECRET")
        .write_stdin(VALUE)
        .assert()
        .failure()
        .stdout("")
        .stderr(predicate::str::contains("sentinel").not());
    assert_eq!(fs::read(&path).unwrap(), original);
    let mut damaged = original;
    damaged.pop();
    fs::write(path, damaged).unwrap();
    command(home.path())
        .args(["get", "token"])
        .assert()
        .failure()
        .stdout("")
        .stderr(predicate::str::contains("sentinel").not());
}

#[cfg(unix)]
#[test]
fn symlinked_stores_and_secret_entries_cannot_escape_the_repository() {
    let home = TempDir::new().unwrap();
    let outside = TempDir::new().unwrap();
    std::os::unix::fs::symlink(outside.path(), home.path().join(".over")).unwrap();
    command(home.path())
        .args(["add", "token"])
        .write_stdin(VALUE)
        .assert()
        .failure();
    assert_eq!(fs::read_dir(outside.path()).unwrap().count(), 0);
    fs::remove_file(home.path().join(".over")).unwrap();
    fs::create_dir_all(home.path().join(".over/secrets")).unwrap();
    let other = outside.path().join("secret");
    fs::write(&other, "untouched").unwrap();
    std::os::unix::fs::symlink(&other, home.path().join(".over/secrets/token.age")).unwrap();
    for operation in ["get", "remove"] {
        let mut removal = command(home.path());
        removal.args([operation, "token"]);
        if operation == "remove" {
            removal.arg("--yes");
        }
        removal.assert().failure().stdout("");
    }
    assert_eq!(fs::read(other).unwrap(), b"untouched");
}
