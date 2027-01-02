use std::fs;
use std::path::Path;
#[cfg(unix)]
use std::process::Command as Process;

use anyhow::Result;
use assert_cmd::Command;
use predicates::prelude::*;
use rstest::rstest;
use tempfile::TempDir;

fn over() -> Command {
    Command::cargo_bin("over").expect("the test binary exists")
}

fn printed_path(path: &Path) -> String {
    let path = path.canonicalize().unwrap();
    let path = path.to_str().unwrap();
    // The CLI uses ordinary Windows paths rather than std's verbatim canonical prefixes.
    #[cfg(windows)]
    let path = if let Some(tail) = path.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{tail}")
    } else {
        path.strip_prefix(r"\\?\").unwrap_or(path).to_owned()
    };
    format!("{path}\n")
}

#[test]
fn navigation_selects_only_the_root_or_explicit_overlay() -> Result<()> {
    let home = TempDir::new()?;
    let elsewhere = TempDir::new()?;
    let overlay = home.path().join("apps/editor '[$];é");
    fs::create_dir_all(&overlay)?;
    fs::write(
        home.path().join("over.toml"),
        "host_overlay = 'missing'\n[apply]\ndefault_to_host = true\n",
    )?;
    over()
        .env("OVER_HOME", home.path())
        .env("OVER_TARGET", elsewhere.path())
        .current_dir(&overlay)
        .arg("cd")
        .assert()
        .success()
        .stdout(printed_path(home.path()));
    over()
        .env("OVER_HOME", elsewhere.path())
        .args([
            "--home",
            home.path().to_str().unwrap(),
            "cd",
            "apps/editor '[$];é",
        ])
        .assert()
        .success()
        .stdout(printed_path(&overlay));
    // Root navigation must remain available when maintenance is needed on broken configuration.
    fs::write(home.path().join("over.toml"), "invalid = [")?;
    over()
        .env("OVER_HOME", home.path())
        .args(["cd", "--verbose", "--debug"])
        .assert()
        .success()
        .stdout(printed_path(home.path()));
    Ok(())
}

#[rstest]
#[case("missing")]
#[case("file")]
#[case(".over")]
#[case("..")]
fn unavailable_or_reserved_navigation_fails_without_stdout(#[case] name: &str) -> Result<()> {
    let home = TempDir::new()?;
    fs::write(home.path().join("file"), "data")?;
    fs::create_dir(home.path().join(".over"))?;
    over()
        .env("OVER_HOME", home.path())
        .args(["cd", name])
        .assert()
        .failure()
        .stdout("")
        .stderr(predicate::str::is_empty().not());
    Ok(())
}

#[test]
fn unavailable_repository_fails_without_stdout() -> Result<()> {
    let home = TempDir::new()?;
    over()
        .env("OVER_HOME", home.path().join("missing"))
        .arg("cd")
        .assert()
        .failure()
        .stdout("")
        .stderr(predicate::str::contains(
            "repository directory is unavailable",
        ));
    Ok(())
}

#[cfg(unix)]
#[test]
fn navigation_rejects_newlines_that_cannot_round_trip_through_shells() -> Result<()> {
    let tmp = TempDir::new()?;
    let root = tmp.path().join("line\nbreak");
    fs::create_dir(&root)?;
    over()
        .env("OVER_HOME", &root)
        .arg("cd")
        .assert()
        .failure()
        .stdout("")
        .stderr(predicate::str::contains(
            "directory path contains a newline",
        ));
    Ok(())
}

// macOS filesystems reject invalid UTF-8 before Over can inspect the directory name.
#[cfg(target_os = "linux")]
#[test]
fn navigation_rejects_directory_names_that_are_not_utf8() -> Result<()> {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    let tmp = TempDir::new()?;
    let root = tmp.path().join(OsStr::from_bytes(b"invalid\xff"));
    fs::create_dir(&root)?;
    over()
        .env("OVER_HOME", &root)
        .arg("cd")
        .assert()
        .failure()
        .stdout("");
    Ok(())
}

#[cfg(unix)]
#[test]
fn navigation_resolves_home_symlinks_and_rejects_escaping_overlays() -> Result<()> {
    let tmp = TempDir::new()?;
    let home = tmp.path().join("real");
    fs::create_dir(&home)?;
    let link = tmp.path().join("link");
    std::os::unix::fs::symlink(&home, &link)?;
    std::os::unix::fs::symlink(tmp.path(), home.join("escape"))?;
    over()
        .env("OVER_HOME", &link)
        .arg("cd")
        .assert()
        .success()
        .stdout(printed_path(&home));
    over()
        .env("OVER_HOME", &link)
        .args(["cd", "escape"])
        .assert()
        .failure()
        .stdout("")
        .stderr(predicate::str::contains("outside the repository"));
    Ok(())
}

#[rstest]
#[case("bash")]
#[case("zsh")]
#[case("fish")]
#[case("powershell")]
#[case("elvish")]
fn setup_composes_the_existing_completion_generator(#[case] shell: &str) -> Result<()> {
    let tmp = TempDir::new()?;
    let completion = over().args(["completion", shell]).output()?;
    assert!(completion.status.success());
    let setup = over()
        .env("OVER_HOME", tmp.path().join("unavailable"))
        .args(["setup", shell])
        .output()?;
    assert!(setup.status.success());
    assert!(
        setup
            .stdout
            .windows(completion.stdout.len())
            .any(|part| part == completion.stdout)
    );
    assert!(setup.stdout.len() > completion.stdout.len());
    over()
        .arg("--help")
        .assert()
        .success()
        .stdout(predicate::str::contains("setup").not());
    over().args(["setup", "--help"]).assert().success();
    Ok(())
}

#[cfg(unix)]
#[rstest]
#[case("bash", "bash", POSIX_TEST)]
#[case("zsh", "zsh", POSIX_TEST)]
#[case("fish", "fish", FISH_TEST)]
#[case("powershell", "pwsh", POWERSHELL_TEST)]
#[case("elvish", "elvish", ELVISH_TEST)]
fn shell_setup_is_idempotent_and_navigation_persists(
    #[case] shell: &str,
    #[case] executable: &str,
    #[case] script: &str,
) -> Result<()> {
    if Process::new(executable).arg("--version").output().is_err() {
        eprintln!("skipping unavailable shell runtime: {executable}");
        return Ok(());
    }
    let tmp = TempDir::new()?;
    let root = tmp.path().join("repository '[$];é");
    let overlay = root.join("apps/editor '[$];é");
    fs::create_dir_all(&overlay)?;
    let setup = over().args(["setup", shell]).output()?;
    assert!(setup.status.success());
    // PowerShell requires a script extension to dot-source rather than launch an external file.
    let setup_path = tmp.path().join("setup.ps1");
    fs::write(&setup_path, setup.stdout)?;
    let binary = assert_cmd::cargo::cargo_bin("over");
    let bin = tmp.path().join("bin");
    fs::create_dir(&bin)?;
    // A native shim records exact argv and exit status without depending on another CLI's parsing.
    let shim = bin.join("over");
    fs::write(
        &shim,
        r#"#!/bin/sh
printf . >> "$OVER_TEST_CALLS"
if [ "${1-}" = test-forward ]; then
    printf '%s\000' "$@" > "$OVER_TEST_ARGS"
    exit 37
fi
exec "$OVER_TEST_BINARY" "$@"
"#,
    )?;
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(&shim, fs::Permissions::from_mode(0o755))?;
    let paths = std::env::join_paths(std::iter::once(bin).chain(std::env::split_paths(
        &std::env::var_os("PATH").unwrap_or_default(),
    )))?;
    let mut command = Process::new(executable);
    match shell {
        "bash" => {
            command.args(["--noprofile", "--norc", "-c"]);
        }
        "zsh" => {
            command.args(["-f", "-c"]);
        }
        "fish" => {
            command.args(["--no-config", "-c"]);
        }
        "powershell" => {
            command.args(["-NoProfile", "-NonInteractive", "-Command"]);
        }
        _ => {
            command.arg("-c");
        }
    }
    let output = command
        .arg(script)
        .current_dir(tmp.path())
        .env("HOME", tmp.path())
        .env("PATH", paths)
        .env("OVER_HOME", &root)
        .env("OVER_TEST_SETUP", setup_path)
        .env("OVER_TEST_ROOT", root.canonicalize()?)
        .env("OVER_TEST_OVERLAY", overlay.canonicalize()?)
        .env("OVER_TEST_START", tmp.path().canonicalize()?)
        .env("OVER_TEST_BINARY", binary)
        .env("OVER_TEST_ARGS", tmp.path().join("args"))
        .env("OVER_TEST_CALLS", tmp.path().join("calls"))
        .output()?;
    assert!(
        output.status.success(),
        "{shell}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim(),
        "OK",
        "{shell}"
    );
    assert_eq!(
        fs::read(tmp.path().join("args"))?,
        b"test-forward\0cd\0two words\0\0'[$];\0"
    );
    Ok(())
}

#[cfg(unix)]
const POSIX_TEST: &str = r#"
set -eu
# Zsh's completion generator expects compdef to have been initialized.
if [ -n "${ZSH_VERSION-}" ]; then autoload -Uz compinit; compinit -D; fi
source "$OVER_TEST_SETUP"
source "$OVER_TEST_SETUP"
if [ -n "${ZSH_VERSION-}" ]; then
    [ "${_comps[over]}" = _over ]
else
    complete -p over >/dev/null
fi
[ "$PWD" = "$OVER_TEST_START" ]
[ ! -e "$OVER_TEST_CALLS" ]
if over test-forward cd 'two words' '' "'[$];"; then exit 12; else [ "$?" -eq 37 ]; fi
over cd
[ "$PWD" = "$OVER_TEST_ROOT" ]
over -dvH "$OVER_TEST_ROOT" cd "apps/editor '[$];é"
[ "$PWD" = "$OVER_TEST_OVERLAY" ]
over --no-color --log-file "$OVER_TEST_START/over.log" cd
[ "$PWD" = "$OVER_TEST_ROOT" ]
over --color --log-file="$OVER_TEST_START/over.log" cd "apps/editor '[$];é"
[ "$PWD" = "$OVER_TEST_OVERLAY" ]
if over cd missing 2>/dev/null; then exit 10; fi
[ "$PWD" = "$OVER_TEST_OVERLAY" ]
over cd --help >/dev/null
[ "$PWD" = "$OVER_TEST_OVERLAY" ]
if over cd one two >/dev/null 2>&1; then exit 13; fi
[ "$PWD" = "$OVER_TEST_OVERLAY" ]
over --version >/dev/null
if over nonexistent-command >/dev/null 2>&1; then exit 11; fi
over cd --home "$OVER_TEST_ROOT"
[ "$PWD" = "$OVER_TEST_ROOT" ]
printf 'OK\n'
"#;

#[cfg(unix)]
const FISH_TEST: &str = r#"
source "$OVER_TEST_SETUP"; or exit 1
set -l completions_before (count (complete -c over))
source "$OVER_TEST_SETUP"; or exit 2
test "$completions_before" -gt 0; or exit 20
test "$completions_before" -eq (count (complete -c over)); or exit 21
test "$PWD" = "$OVER_TEST_START"; or exit 3
test ! -e "$OVER_TEST_CALLS"; or exit 16
over test-forward cd 'two words' '' "'[\$];"
test $status -eq 37; or exit 17
over cd; or exit 4
test "$PWD" = "$OVER_TEST_ROOT"; or exit 5
over -dvH "$OVER_TEST_ROOT" cd "apps/editor '[\$];é"; or exit 6
test "$PWD" = "$OVER_TEST_OVERLAY"; or exit 7
over --no-color --log-file "$OVER_TEST_START/over.log" cd; or exit 22
test "$PWD" = "$OVER_TEST_ROOT"; or exit 23
over --color --log-file="$OVER_TEST_START/over.log" cd "apps/editor '[\$];é"; or exit 24
test "$PWD" = "$OVER_TEST_OVERLAY"; or exit 25
over cd missing 2>/dev/null; and exit 8
test "$PWD" = "$OVER_TEST_OVERLAY"; or exit 9
over cd --help >/dev/null; or exit 10
test "$PWD" = "$OVER_TEST_OVERLAY"; or exit 11
over cd one two >/dev/null 2>&1; and exit 18
test "$PWD" = "$OVER_TEST_OVERLAY"; or exit 19
over --version >/dev/null; or exit 12
over nonexistent-command >/dev/null 2>&1; and exit 13
over cd --home "$OVER_TEST_ROOT"; or exit 14
test "$PWD" = "$OVER_TEST_ROOT"; or exit 15
printf 'OK\n'
"#;

#[cfg(unix)]
const POWERSHELL_TEST: &str = r#"
$ErrorActionPreference = 'Stop'
. $env:OVER_TEST_SETUP
. $env:OVER_TEST_SETUP
if ('cd' -cnotin (TabExpansion2 'over c' 6).CompletionMatches.CompletionText) { throw 'completion registration lost' }
if ($PWD.Path -cne $env:OVER_TEST_START) { throw 'source changed directory' }
if (Test-Path -LiteralPath $env:OVER_TEST_CALLS) { throw 'source invoked over' }
over test-forward cd 'two words' '' "'[`$];"
if ($LASTEXITCODE -ne 37) { throw 'argument forwarding lost status' }
over cd
if ($PWD.Path -cne $env:OVER_TEST_ROOT) { throw 'root navigation' }
over -dvH $env:OVER_TEST_ROOT cd "apps/editor '[`$];é"
if ($PWD.Path -cne $env:OVER_TEST_OVERLAY) { throw 'overlay navigation' }
over --no-color --log-file "$env:OVER_TEST_START/over.log" cd
if ($PWD.Path -cne $env:OVER_TEST_ROOT) { throw 'navigation after a log file' }
over --color "--log-file=$env:OVER_TEST_START/over.log" cd "apps/editor '[`$];é"
if ($PWD.Path -cne $env:OVER_TEST_OVERLAY) { throw 'navigation after an attached log file' }
over cd missing 2>$null
if ($LASTEXITCODE -eq 0) { throw 'failure status lost' }
over cd --help >$null
if ($PWD.Path -cne $env:OVER_TEST_OVERLAY) { throw 'help changed directory' }
over cd one two 2>$null
if ($LASTEXITCODE -eq 0 -or $PWD.Path -cne $env:OVER_TEST_OVERLAY) { throw 'invalid arguments navigated' }
over --version >$null
if ($LASTEXITCODE -ne 0) { throw 'ordinary dispatch failed' }
over nonexistent-command 2>$null
if ($LASTEXITCODE -eq 0) { throw 'ordinary failure status lost' }
over cd --home $env:OVER_TEST_ROOT
if ($PWD.Path -cne $env:OVER_TEST_ROOT) { throw 'global options after cd' }
'OK'
"#;

#[cfg(unix)]
const ELVISH_TEST: &str = r#"
use os
# The editor namespace exists only interactively; supply its completion registry for this subprocess.
var edit: = (ns [&completion:=(ns [&arg-completer=[&]])])
var over~ = $nil
eval (slurp < $E:OVER_TEST_SETUP) &on-end={|ns| set over~ = $ns[over~] }
eval (slurp < $E:OVER_TEST_SETUP) &on-end={|ns| set over~ = $ns[over~] }
if (not (has-key $edit:completion:arg-completer over)) { fail 'completion registration lost' }
if (not-eq $pwd $E:OVER_TEST_START) { fail 'source changed directory' }
if (os:exists $E:OVER_TEST_CALLS) { fail 'source invoked over' }
var forwarded = ?(over test-forward cd 'two words' '' "'[$];")
if (not-eq $forwarded[reason][exit-status] 37) { fail 'argument forwarding lost status' }
over cd
if (not-eq $pwd $E:OVER_TEST_ROOT) { fail 'root navigation' }
over -dvH $E:OVER_TEST_ROOT cd "apps/editor '[$];é"
if (not-eq $pwd $E:OVER_TEST_OVERLAY) { fail 'overlay navigation' }
over --no-color --log-file $E:OVER_TEST_START/over.log cd
if (not-eq $pwd $E:OVER_TEST_ROOT) { fail 'navigation after a log file' }
over --color --log-file=$E:OVER_TEST_START/over.log cd "apps/editor '[$];é"
if (not-eq $pwd $E:OVER_TEST_OVERLAY) { fail 'navigation after an attached log file' }
var failed = $false
try { over cd missing 2>/dev/null } catch { set failed = $true }
if (not $failed) { fail 'failure status lost' }
over cd --help >/dev/null
if (not-eq $pwd $E:OVER_TEST_OVERLAY) { fail 'help changed directory' }
set failed = $false
try { over cd one two 2>/dev/null } catch { set failed = $true }
if (not $failed) { fail 'invalid arguments succeeded' }
if (not-eq $pwd $E:OVER_TEST_OVERLAY) { fail 'invalid arguments navigated' }
over --version >/dev/null
set failed = $false
try { over nonexistent-command 2>/dev/null } catch { set failed = $true }
if (not $failed) { fail 'ordinary failure status lost' }
over cd --home $E:OVER_TEST_ROOT
if (not-eq $pwd $E:OVER_TEST_ROOT) { fail 'global options after cd' }
echo OK
"#;
