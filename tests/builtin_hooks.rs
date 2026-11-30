//! Native executable fixtures also exercise winget on Windows without a shell.
#![cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]

use std::fs;

use assert_cmd::Command;
use serde_json::json;

#[test]
fn native_builtins_run_without_a_shell_and_keep_the_lifecycle_environment() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("repository with spaces");
    let target = temp.path().join("target");
    let bin = temp.path().join("bin");
    let trace = temp.path().join("trace");
    fs::create_dir_all(source.join("selected")).unwrap();
    fs::create_dir_all(&target).unwrap();
    fs::create_dir_all(&bin).unwrap();
    let recorder = temp.path().join("recorder.rs");
    // A native fixture avoids testing Windows process execution through a POSIX compatibility shell.
    fs::write(&recorder, r#"
use std::{env, fs::OpenOptions, io::Write, path::Path};
fn main() {
    if Path::new(&env::args().next().unwrap()).file_stem().unwrap() == "sh" {
        std::process::exit(87);
    }
    let mut trace = OpenOptions::new().create(true).append(true).open(env::var_os("BUILTIN_TRACE").unwrap()).unwrap();
    writeln!(trace, "{}:{}:{}", env::var("OVER_HOOK_ACTIVE").unwrap(), env::var("OVER_HOOK_EVENT").unwrap(), env::var("TOKEN").unwrap()).unwrap();
    for arg in env::args().skip(1) { writeln!(trace, "{arg}").unwrap(); }
}
"#).unwrap();
    let manager = if cfg!(windows) { "winget" } else { "brew" };
    let executable = bin.join(format!("{manager}{}", std::env::consts::EXE_SUFFIX));
    let output = std::process::Command::new("rustc")
        .arg(&recorder)
        .arg("-o")
        .arg(&executable)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    fs::copy(
        &executable,
        bin.join(format!("sh{}", std::env::consts::EXE_SUFFIX)),
    )
    .unwrap();
    let builtin = if cfg!(windows) { "winget" } else { "homebrew" };
    fs::write(source.join("over.yaml"), serde_json::to_vec(&json!({"hooks":{"post-apply":[{
        "builtin":builtin,"packages":["Git.Git","literal ' $(argument)"],"env":{"TOKEN":"{{ 'rendered' }}"}
    }]}})).unwrap()).unwrap();
    fs::write(source.join("selected/over.yaml"), "{}\n").unwrap();
    let path = std::env::join_paths(std::iter::once(bin).chain(std::env::split_paths(
        &std::env::var_os("PATH").unwrap_or_default(),
    )))
    .unwrap();
    Command::new(assert_cmd::cargo::cargo_bin!("over"))
        .env_remove("OVER_HOME")
        .env_remove("OVER_HOOK_ACTIVE")
        .env("BUILTIN_TRACE", &trace)
        .env("PATH", path)
        .arg("--home")
        .arg(&source)
        .args(["apply", "selected", "--no-prompt", "--target"])
        .arg(&target)
        .assert()
        .success();
    let expected = if cfg!(windows) {
        "1:post-apply:rendered\ninstall\n--exact\n--id\nGit.Git\n1:post-apply:rendered\ninstall\n--exact\n--id\nliteral ' $(argument)\n"
    } else {
        "1:post-apply:rendered\ninstall\n--formula\n--\nGit.Git\nliteral ' $(argument)\n"
    };
    assert_eq!(fs::read_to_string(trace).unwrap(), expected);
}
