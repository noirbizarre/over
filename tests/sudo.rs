//! A sudo stand-in exercises the helper protocol; an opt-in Linux test checks real ownership.
#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Output;

use assert_cmd::Command;
use serde_json::json;

struct Fixture {
    temp: tempfile::TempDir,
    source: PathBuf,
    target: PathBuf,
    bin: PathBuf,
    trace: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source with spaces");
        let target = temp.path().join("target with spaces");
        let bin = temp.path().join("bin");
        let trace = temp.path().join("sudo.trace");
        fs::create_dir_all(source.join("overlay")).unwrap();
        fs::write(source.join("over.yaml"), "{}\n").unwrap();
        fs::create_dir_all(&target).unwrap();
        fs::create_dir_all(&bin).unwrap();
        let sudo = bin.join("sudo");
        fs::write(&sudo, "#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"$FAKE_SUDO_TRACE\"\nif [ -n \"$FAKE_SUDO_MARKER\" ]; then printf '%s\\n' \"$FAKE_SUDO_MARKER\" >&2; fi\nwhile [ \"$1\" = -n ] || [ \"$1\" = -b ] || [ \"$1\" = -- ]; do shift; done\nenv -i HOME=/sudo-home PATH=/usr/bin:/bin \"$@\" &\nexit 0\n").unwrap();
        fs::set_permissions(sudo, fs::Permissions::from_mode(0o755)).unwrap();
        Self {
            temp,
            source,
            target,
            bin,
            trace,
        }
    }

    fn config(&self, value: serde_json::Value) {
        fs::write(
            self.source.join("overlay/over.yaml"),
            serde_json::to_vec(&value).unwrap(),
        )
        .unwrap();
    }

    fn generated_checkout(&self, target: &Path, ownership: Option<serde_json::Value>) {
        let mut config = json!({
            "sudo": true,
            "mode": "checkout",
            "target": target,
            "rules": [{
                "path": "**/*.jinja",
                "template": true,
                "strip_extension": true,
                "permissions": "0644"
            }]
        });
        if let Some(permissions) = ownership {
            config["permissions"] = permissions;
        }
        self.config(config);
        let nested = self.source.join("overlay/nested/deeper");
        fs::create_dir_all(&nested).unwrap();
        fs::write(nested.join("file.jinja"), "{{ 'rendered' }}\n").unwrap();
        self.commit();
    }

    fn command(&self, verb: &str) -> Command {
        self.selected_command(verb, true)
    }

    fn selected_command(&self, verb: &str, named: bool) -> Command {
        let mut command = self.base_command();
        command.arg(verb);
        if verb == "unapply" {
            command.arg("--yes");
        }
        // Doctor checks every overlay and accepts no overlay name.
        if named && verb != "doctor" {
            command.arg("overlay");
        }
        command.arg("--target").arg(&self.target);
        command
    }

    fn base_command(&self) -> Command {
        let mut command = Command::new(assert_cmd::cargo::cargo_bin!("over"));
        self.configure_command(&mut command);
        let path = std::env::join_paths(std::iter::once(self.bin.clone()).chain(
            std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()),
        ))
        .unwrap();
        command
            .env("PATH", path)
            .env("FAKE_SUDO_TRACE", &self.trace);
        command
    }

    fn configure_command(&self, command: &mut Command) {
        command
            .env("XDG_STATE_HOME", self.temp.path().join("state"))
            .env("XDG_CACHE_HOME", self.temp.path().join("cache"))
            .env("XDG_CONFIG_HOME", self.temp.path().join("config"))
            .env_remove("OVER_HOME")
            .env_remove("OVER_HOOK_ACTIVE")
            .arg("--home")
            .arg(&self.source);
    }

    fn forbid_sudo(&self) {
        fs::write(
            self.bin.join("sudo"),
            "#!/bin/sh\nprintf 'unexpected sudo\\n' >> \"$FAKE_SUDO_TRACE\"\nexit 1\n",
        )
        .unwrap();
        fs::write(&self.trace, "").unwrap();
    }

    fn starts(&self) -> usize {
        fs::read_to_string(&self.trace)
            .unwrap_or_default()
            .lines()
            .count()
    }

    fn commit(&self) {
        let repo = git2::Repository::init(&self.source).unwrap();
        let mut index = repo.index().unwrap();
        index
            .add_all(["*"], git2::IndexAddOption::DEFAULT, None)
            .unwrap();
        index.write().unwrap();
        let tree = repo.find_tree(index.write_tree().unwrap()).unwrap();
        let signature = git2::Signature::now("Sudo tests", "sudo@example.invalid").unwrap();
        let parent = repo.head().ok().map(|head| head.peel_to_commit().unwrap());
        let parents = parent.iter().collect::<Vec<_>>();
        repo.commit(
            Some("HEAD"),
            &signature,
            &signature,
            "fixture",
            &tree,
            &parents,
        )
        .unwrap();
    }
}

#[rstest::rstest]
#[case::cancelled("\u{1b}", &[], false, false, false)]
#[case::unrelated("ordinary\r", &[], false, true, false)]
#[case::privileged("overlay\r", &[], false, false, true)]
#[case::privileged_with_exclusions("overlay\r", &["--skip", "unused"], false, false, true)]
#[case::privileged_dependency("ordinary\r", &[], true, true, true)]
#[case::metadata_only_dependency("ordinary\r", &["--no-uses"], true, true, false)]
fn apply_picker_defers_sudo_until_the_confirmed_deployment_requires_it(
    #[case] answer: &str,
    #[case] flags: &[&str],
    #[case] uses: bool,
    #[case] deploys_ordinary: bool,
    #[case] deploys_privileged: bool,
) {
    let fixture = Fixture::new();
    let privileged = fixture.target.join("redirected/privileged");
    // Redirected sudo mappings require elevated metadata reads even on accessible targets.
    fixture.config(json!({
        "target": "~/privileged-base",
        "data": {"value": "from dependency"},
        "rules": [{"path": "privileged", "target": privileged, "sudo": true}]
    }));
    fs::write(fixture.source.join("overlay/privileged"), "privileged").unwrap();
    let ordinary = fixture.source.join("ordinary");
    fs::create_dir(&ordinary).unwrap();
    let mut config = json!({"rules": [{"path": "regular", "template": true}]});
    let (source, rendered) = if uses {
        config["uses"] = json!(["overlay"]);
        ("{{ overlays.overlay.data.value }}", "from dependency")
    } else {
        ("ordinary", "ordinary")
    };
    fs::write(
        ordinary.join("over.yaml"),
        serde_json::to_vec(&config).unwrap(),
    )
    .unwrap();
    fs::write(ordinary.join("regular"), source).unwrap();
    fixture.commit();

    let picker = "Choose an overlay";
    let sudo_marker = "FAKE_SUDO_STARTED";
    let diagnostic = fixture.temp.path().join("diagnostic.log");
    let apply = fixture.selected_command("apply", false);
    let mut command = std::process::Command::new("python3");
    command
        .current_dir(fixture.temp.path())
        .args(["-c", include_str!("fixtures/age-pty.py")])
        .arg(serde_json::to_string(&[(picker, answer)]).unwrap())
        .arg(apply.get_program())
        .args(apply.get_args())
        .args(flags)
        .arg("--log-file")
        .arg(&diagnostic)
        .env("FAKE_SUDO_MARKER", sudo_marker)
        .env("NO_COLOR", "1")
        .env("TERM", "xterm");
    for (key, value) in apply.get_envs() {
        if let Some(value) = value {
            command.env(key, value);
        } else {
            command.env_remove(key);
        }
    }
    let output = command.output().unwrap();
    let transcript = String::from_utf8_lossy(&output.stdout);
    let log = fs::read_to_string(diagnostic).unwrap();
    assert!(log.contains("run start command=apply"));
    assert!(log.contains("run end command=apply"));
    assert!(!log.contains(answer));
    assert_ne!(
        output.status.code(),
        Some(124),
        "picker timed out: {transcript}"
    );
    assert_ne!(
        output.status.code(),
        Some(125),
        "missing prompt: {transcript}"
    );
    assert_eq!(
        output.status.success(),
        deploys_ordinary || deploys_privileged,
        "{transcript}"
    );
    let picker_start = transcript
        .find(picker)
        .unwrap_or_else(|| panic!("{transcript}"));
    if deploys_privileged {
        let sudo_start = transcript
            .find(sudo_marker)
            .unwrap_or_else(|| panic!("{transcript}"));
        assert!(picker_start < sudo_start, "{transcript}");
        assert_eq!(fs::read_to_string(&privileged).unwrap(), "privileged");
    } else {
        assert!(!privileged.exists());
    }
    assert_eq!(
        fixture.starts(),
        usize::from(deploys_privileged),
        "{transcript}"
    );

    let regular = fixture.target.join("regular");
    if deploys_ordinary {
        assert_eq!(fs::read_to_string(&regular).unwrap(), rendered);
    } else {
        assert!(!regular.exists());
    }
}

#[cfg(target_os = "linux")]
#[rstest::rstest]
#[case("apt", "apt-get")]
#[case("pacman", "pacman")]
#[case("dnf", "dnf")]
#[case("apk", "apk")]
fn system_builtins_share_target_elevation_and_preserve_quoted_operands(
    #[case] builtin: &str,
    #[case] program: &str,
) {
    let fixture = Fixture::new();
    let output = fixture.temp.path().join("arguments");
    let executable = fixture.bin.join(program);
    fs::write(
        &executable,
        "#!/bin/sh\nprintf '%s\\n' \"$@\" >> \"$BUILTIN_TRACE\"\n",
    )
    .unwrap();
    fs::set_permissions(executable, fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!("{}:/usr/bin:/bin", fixture.bin.display());
    let operands = [
        "space value",
        "quote'value",
        "$(touch sentinel)",
        "semi;colon",
    ];
    fixture.config(json!({"sudo":true,"hooks":{"install":[
        {"builtin":builtin,"packages":operands,"env":{"PATH":path,"BUILTIN_TRACE":output}},
        {"builtin":builtin,"packages":["second"],"env":{"PATH":path,"BUILTIN_TRACE":output}}
    ]}}));
    fs::write(fixture.source.join("overlay/file"), "deployed").unwrap();
    fixture
        .command("apply")
        .args(["--install", "--no-prompt"])
        .assert()
        .success();
    assert_eq!(fixture.starts(), 1);
    let args = fs::read_to_string(output).unwrap();
    assert!(args.contains(&format!("{}\n", operands.join("\n"))));
    assert!(args.ends_with("second\n"));
    assert!(!fixture.source.join("overlay/sentinel").exists());
}

#[cfg(target_os = "linux")]
#[test]
fn explicit_false_and_empty_builtin_plans_never_acquire_sudo() {
    let fixture = Fixture::new();
    fixture.forbid_sudo();
    let executable = fixture.bin.join("apt-get");
    fs::write(&executable, "#!/bin/sh\nexit 0\n").unwrap();
    fs::set_permissions(executable, fs::Permissions::from_mode(0o755)).unwrap();
    fixture.config(json!({"hooks":{"install":[
        {"builtin":"apt","packages":["git"],"sudo":false},
        {"builtin":"apt","packages":[],"cwd":"{{ missing }}"},
        {"builtin":"pacman","when":"false","packages":"{{ missing }}"}
    ]}}));
    fixture
        .command("apply")
        .args(["--install", "--no-prompt"])
        .assert()
        .success();
    assert_eq!(fixture.starts(), 0);
}

#[rstest::rstest]
#[case("status")]
#[case("show")]
#[case("diff")]
#[case("lint")]
#[case("doctor")]
fn read_only_commands_inspect_sudo_managed_targets_without_authentication(#[case] verb: &str) {
    let fixture = Fixture::new();
    fixture.config(json!({"sudo": true, "uses": ["dependency"], "rules": [
        {"path": "nested/file", "sudo": true}
    ]}));
    fs::create_dir_all(fixture.source.join("overlay/nested")).unwrap();
    fs::write(fixture.source.join("overlay/nested/file"), "source").unwrap();
    fs::create_dir_all(fixture.source.join("dependency")).unwrap();
    fs::write(fixture.source.join("dependency/over.yaml"), "sudo: true\n").unwrap();
    fs::write(fixture.source.join("dependency/other"), "dependency").unwrap();
    fixture.commit();
    fixture.command("apply").assert().success();
    fixture.forbid_sudo();
    fixture.command(verb).assert().success();
    if verb == "status" {
        fixture.command(verb).arg("--short").assert().success();
        fixture
            .selected_command(verb, false)
            .current_dir(&fixture.target)
            .assert()
            .success();
    }
    assert_eq!(fixture.starts(), 0);
}

#[test]
fn git_status_and_add_preview_never_authenticate_for_mapped_targets() {
    let fixture = Fixture::new();
    fixture.config(json!({"sudo": true, "target": fixture.target}));
    fs::write(fixture.source.join("overlay/file"), "source").unwrap();
    fixture.commit();
    fixture.command("apply").assert().success();
    let repo = git2::Repository::init(&fixture.target).unwrap();
    repo.config()
        .unwrap()
        .set_str("over.overlay", "overlay")
        .unwrap();
    fs::write(fixture.target.join("new"), "new").unwrap();
    fixture.forbid_sudo();
    fixture
        .base_command()
        .args(["git", "status"])
        .current_dir(&fixture.target)
        .assert()
        .success();
    fixture
        .base_command()
        .args(["git", "add", "--dry-run", "new"])
        .current_dir(&fixture.target)
        .assert()
        .success();
    assert_eq!(fixture.starts(), 0);
    assert!(!fixture.source.join("overlay/new").exists());
}

#[test]
fn inaccessible_targets_report_inspection_errors_without_authentication() {
    // Root can read mode-000 files, so it cannot exercise this permission failure.
    if unsafe { libc::geteuid() } == 0 {
        return;
    }
    let fixture = Fixture::new();
    fixture.config(json!({"sudo": true, "mode": "checkout", "target": fixture.target}));
    fs::write(fixture.source.join("overlay/file"), "source").unwrap();
    fixture.commit();
    fixture.command("apply").assert().success();
    fixture.forbid_sudo();
    let path = fixture.target.join("file");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o000)).unwrap();
    let output = fixture
        .command("status")
        .assert()
        .failure()
        .get_output()
        .clone();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    let output = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.contains("✘ Check failed\n"), "{output}");
    assert!(
        output.contains(&path.to_string_lossy().to_string()),
        "{output}"
    );
    assert!(output.contains("permission denied"), "{output}");
    assert_eq!(output.matches("over status --sudo").count(), 1, "{output}");
    assert_eq!(fixture.starts(), 0);

    let repo = git2::Repository::init(&fixture.target).unwrap();
    repo.config()
        .unwrap()
        .set_str("over.overlay", "overlay")
        .unwrap();
    let restricted = fixture.target.join("restricted");
    fs::create_dir(&restricted).unwrap();
    fs::set_permissions(&restricted, fs::Permissions::from_mode(0o000)).unwrap();
    let output = fixture
        .base_command()
        .args(["git", "status"])
        .current_dir(&fixture.target)
        .assert()
        .failure()
        .get_output()
        .clone();
    fs::set_permissions(&restricted, fs::Permissions::from_mode(0o700)).unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("inspect"), "{stderr}");
    assert_eq!(fixture.starts(), 0);
}

#[test]
fn status_sudo_uses_a_single_read_only_helper_for_privileged_checkouts() {
    let fixture = Fixture::new();
    fixture.config(json!({"sudo": true, "mode": "checkout", "target": fixture.target}));
    fs::write(fixture.source.join("overlay/file"), "source").unwrap();
    fixture.commit();
    fixture.command("apply").assert().success();
    fs::write(&fixture.trace, "").unwrap();
    let log = fixture.temp.path().join("status.log");

    let output = fixture
        .command("status")
        .arg("--sudo")
        .arg("--log-file")
        .arg(&log)
        .assert()
        .success()
        .get_output()
        .clone();
    assert!(!String::from_utf8_lossy(&output.stderr).contains("over status --sudo"));
    let trace = fs::read_to_string(&fixture.trace).unwrap();
    assert_eq!(trace.lines().count(), 1, "{trace}");
    assert!(trace.contains("read-only"), "{trace}");
    let log = fs::read_to_string(log).unwrap();
    assert!(log.contains("sudo=true"), "{log}");
    assert!(log.contains("sudo_suggested=false"), "{log}");
    assert_eq!(
        fs::read_to_string(fixture.target.join("file")).unwrap(),
        "source"
    );
}

#[test]
fn status_warns_once_for_multiple_unreadable_privileged_overlays() {
    if unsafe { libc::geteuid() } == 0 {
        return;
    }
    let fixture = Fixture::new();
    let other_target = fixture.temp.path().join("other target");
    fs::create_dir_all(&other_target).unwrap();
    fixture.config(json!({"sudo": true, "mode": "checkout", "target": fixture.target}));
    fs::write(fixture.source.join("overlay/file"), "first").unwrap();
    fs::create_dir(fixture.source.join("other")).unwrap();
    fs::write(
        fixture.source.join("other/over.yaml"),
        serde_json::to_vec(&json!({"sudo": true, "mode": "checkout", "target": other_target}))
            .unwrap(),
    )
    .unwrap();
    fs::write(fixture.source.join("other/file"), "second").unwrap();
    fixture.commit();
    fixture.command("apply").assert().success();
    fixture
        .selected_command("apply", false)
        .arg("other")
        .assert()
        .success();
    fixture.forbid_sudo();
    for path in [fixture.target.join("file"), other_target.join("file")] {
        fs::set_permissions(path, fs::Permissions::from_mode(0o000)).unwrap();
    }
    let log = fixture.temp.path().join("status.log");
    let output = fixture
        .base_command()
        .args(["status", "overlay", "other", "--short"])
        .arg("--log-file")
        .arg(&log)
        .assert()
        .failure()
        .get_output()
        .clone();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(stderr.matches("over status --sudo").count(), 1, "{stderr}");
    assert_eq!(stderr.matches("permission denied").count(), 2, "{stderr}");
    assert!(output.stdout.is_empty());
    let log = fs::read_to_string(log).unwrap();
    assert!(log.contains("sudo=false"), "{log}");
    assert!(log.contains("sudo_suggested=true"), "{log}");
    assert!(!log.contains("first") && !log.contains("second"), "{log}");
    assert_eq!(fixture.starts(), 0);

    let status = fixture.base_command();
    let output = std::process::Command::new("/usr/bin/python3")
        .args(["-c", include_str!("fixtures/age-pty.py"), "[]"])
        .arg(status.get_program())
        .args(status.get_args())
        .args(["status", "overlay", "other", "--short"])
        .envs(
            status
                .get_envs()
                .filter_map(|(key, value)| value.map(|value| (key, value))),
        )
        .env_remove("NO_COLOR")
        .env("CLICOLOR_FORCE", "1")
        .env("TERM", "xterm")
        .output()
        .unwrap();
    let transcript = String::from_utf8_lossy(&output.stdout);
    assert!(transcript.contains("\x1b[33mwarning:\x1b[0m"), "{output:?}");
}

#[test]
fn status_does_not_suggest_sudo_for_an_unreadable_non_sudo_rule() {
    if unsafe { libc::geteuid() } == 0 {
        return;
    }
    let fixture = Fixture::new();
    fixture.config(
        json!({"sudo": true, "mode": "checkout", "target": fixture.target,
        "rules": [{"path": "file", "sudo": false}]}),
    );
    fs::write(fixture.source.join("overlay/file"), "source").unwrap();
    fixture.commit();
    fixture.command("apply").assert().success();
    fixture.forbid_sudo();
    fs::set_permissions(
        fixture.target.join("file"),
        fs::Permissions::from_mode(0o000),
    )
    .unwrap();
    let output = fixture
        .command("status")
        .arg("--short")
        .assert()
        .failure()
        .get_output()
        .clone();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("permission denied"), "{stderr}");
    assert!(!stderr.contains("over status --sudo"), "{stderr}");
    assert_eq!(fixture.starts(), 0);
}

#[test]
#[ignore = "requires non-root invocation and passwordless sudo in a disposable Linux environment"]
#[cfg(target_os = "linux")]
fn status_sudo_reads_a_root_owned_checkout_file_without_changing_permissions() {
    assert_ne!(unsafe { libc::geteuid() }, 0);
    let fixture = Fixture::new();
    fixture.config(json!({"sudo": true, "mode": "checkout", "target": fixture.target}));
    fs::write(fixture.source.join("overlay/file"), "source").unwrap();
    fixture.commit();
    fixture.command("apply").assert().success();
    let path = fixture.target.join("file");
    assert!(
        std::process::Command::new("sudo")
            .args(["-n", "chown", "0:0"])
            .arg(&path)
            .status()
            .unwrap()
            .success()
    );
    assert!(
        std::process::Command::new("sudo")
            .args(["-n", "chmod", "0640"])
            .arg(&path)
            .status()
            .unwrap()
            .success()
    );
    fixture.command("status").assert().failure();
    let output = fixture
        .command("status")
        .arg("--sudo")
        .env("PATH", std::env::var_os("PATH").unwrap())
        .output()
        .unwrap();
    let metadata = fs::metadata(&path).unwrap();
    assert!(output.status.success(), "{output:?}");
    use std::os::unix::fs::MetadataExt;
    assert_eq!(metadata.uid(), 0);
    assert_eq!(metadata.permissions().mode() & 0o777, 0o640);
}

fn assert_scaffold_inspection_failure(lint: &Output, status: &Output, blocked_path: &Path) {
    assert!(!lint.status.success(), "{lint:?}");
    let report: serde_json::Value = serde_json::from_slice(&lint.stdout)
        .unwrap_or_else(|error| panic!("expected lint JSON: {error}: {lint:?}"));
    let mut messages = report["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|entry| entry["message"].as_str());
    let denied = std::io::Error::from_raw_os_error(libc::EACCES).to_string();
    let blocked_path = blocked_path.to_string_lossy();
    assert!(
        messages.any(|message| {
            message.contains("failed to inspect")
                && message.contains(blocked_path.as_ref())
                && message.contains(&denied)
        }),
        "{report}"
    );

    assert!(!status.status.success(), "{status:?}");
    let status = format!(
        "{}{}",
        String::from_utf8_lossy(&status.stdout),
        String::from_utf8_lossy(&status.stderr)
    );
    assert!(status.contains("✘ Check failed\n"), "{status}");
    assert!(status.contains(blocked_path.as_ref()), "{status}");
    assert!(status.contains("permission denied"), "{status}");
}

#[test]
fn inaccessible_scaffolds_name_the_path_in_lint_without_sudo() {
    // Root bypasses the traversal restriction that this test exercises.
    if unsafe { libc::geteuid() } == 0 {
        return;
    }
    let fixture = Fixture::new();
    fixture.generated_checkout(&fixture.target, None);
    fixture.command("apply").assert().success();
    fixture.forbid_sudo();

    let scaffold = fixture.target.join("nested");
    let original = fs::metadata(&scaffold).unwrap().permissions();
    fs::set_permissions(&scaffold, fs::Permissions::from_mode(0o000)).unwrap();
    let lint = fixture.command("lint").arg("--json").output();
    let status = fixture.command("status").output();
    fs::set_permissions(&scaffold, original).unwrap();

    assert_scaffold_inspection_failure(&lint.unwrap(), &status.unwrap(), &scaffold.join("deeper"));
    assert_eq!(fixture.starts(), 0);
}

// In a disposable Linux environment with Git and noninteractive sudo on the
// system PATH, run as a non-root user with sudo policy preserving both masks:
// cargo test --test sudo elevated_checkout_scaffolds_respect_umask -- --ignored --nocapture
#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires non-root invocation and real sudo in a disposable Linux environment"]
fn elevated_checkout_scaffolds_respect_umask() {
    const SYSTEM_PATH: &str = "/usr/bin:/bin";

    fn sudo() -> std::process::Command {
        let mut command = std::process::Command::new("sudo");
        command.env("PATH", SYSTEM_PATH).args(["-n", "--"]);
        command
    }

    struct Cleanup<'a>(&'a Path);
    impl Drop for Cleanup<'_> {
        fn drop(&mut self) {
            // The target is a fixed child of a private fixture, never a path from CLI output.
            match sudo().args(["rm", "-rf", "--"]).arg(self.0).output() {
                Ok(output) if output.status.success() => {}
                result => eprintln!("could not clean up {}: {result:?}", self.0.display()),
            }
        }
    }

    assert_ne!(unsafe { libc::geteuid() }, 0, "run as a non-root user");
    for (umask, expected_mode) in [("077", "700"), ("022", "755")] {
        let fixture = Fixture::new();
        fs::set_permissions(fixture.temp.path(), fs::Permissions::from_mode(0o700)).unwrap();
        // The CLI's base target exists; only the configured checkout root starts absent.
        let target = fixture.target.join("checkout");
        fixture.generated_checkout(&target, Some(json!({"owner": "root", "group": "root"})));
        let _cleanup = Cleanup(&target);

        // Change only the apply process's mask to avoid races with other tests.
        let mut apply = Command::new("/bin/sh");
        apply
            .args(["-c", "umask \"$1\" && shift && exec \"$@\"", "apply", umask])
            .arg(assert_cmd::cargo::cargo_bin!("over"))
            .env("PATH", SYSTEM_PATH)
            .env("HOME", fixture.temp.path())
            .current_dir(fixture.temp.path());
        fixture.configure_command(&mut apply);
        apply
            .args(["apply", "overlay", "--no-prompt", "--target"])
            .arg(&fixture.target)
            .assert()
            .success();

        let scaffold = target.join("nested");
        let deeper = scaffold.join("deeper");
        let leaf = deeper.join("file");
        // Inspect hidden descendants separately; Over's status and lint run as the caller.
        let metadata = sudo()
            .args(["stat", "-c", "%u:%g %a", "--"])
            .args([&target, &scaffold, &deeper, &leaf])
            .output()
            .unwrap();
        assert!(metadata.status.success(), "{metadata:?}");
        let expected = format!("0:0 {expected_mode}\n").repeat(3) + "0:0 644\n";
        assert_eq!(
            String::from_utf8(metadata.stdout).unwrap(),
            expected,
            "umask {umask}; check sudo policy"
        );

        fixture.forbid_sudo();
        let mut lint = fixture.command("lint");
        let mut status = fixture.command("status");
        for command in [&mut lint, &mut status] {
            command
                .env("HOME", fixture.temp.path())
                .current_dir(fixture.temp.path());
        }
        lint.arg("--json");
        if umask == "077" {
            // With a restricted checkout root the first denied path can be above `deeper`.
            assert_scaffold_inspection_failure(
                &lint.output().unwrap(),
                &status.output().unwrap(),
                &scaffold,
            );
        } else {
            lint.assert().success();
            status.assert().success();
            assert_eq!(fs::read_to_string(leaf).unwrap().trim(), "rendered");
        }
        assert_eq!(fixture.starts(), 0);
    }
}

#[rstest::rstest]
#[case("unapply")]
#[case("restore")]
fn destructive_previews_inspect_without_authentication_or_changes(#[case] verb: &str) {
    let fixture = Fixture::new();
    fixture.config(json!({"sudo": true, "mode": "checkout"}));
    fs::write(fixture.source.join("overlay/file"), "source").unwrap();
    fixture.commit();
    fixture.command("apply").assert().success();
    // Unapply refuses modified checkouts even in previews; restore needs an edit to discard.
    let content = if verb == "restore" {
        "local edit"
    } else {
        "source"
    };
    fs::write(fixture.target.join("file"), content).unwrap();
    let index = fs::read(fixture.source.join(".git/index")).unwrap();
    let state_path = fixture.temp.path().join("state/over/virtual_checkout.toml");
    let state = fs::read(&state_path).unwrap();
    fixture.forbid_sudo();
    if verb == "restore" {
        fixture
            .base_command()
            .args(["restore", "--overlay", "overlay", "--dry-run", "--target"])
            .arg(&fixture.target)
            .arg(fixture.target.join("file"))
            .assert()
            .success();
    } else {
        fixture.command(verb).arg("--dry-run").assert().success();
    }
    assert_eq!(fixture.starts(), 0);
    assert_eq!(
        fs::read_to_string(fixture.target.join("file")).unwrap(),
        content
    );
    assert_eq!(fs::read(fixture.source.join(".git/index")).unwrap(), index);
    assert_eq!(fs::read(&state_path).unwrap(), state);
}

#[test]
fn history_resolves_privileged_mapped_ownership_without_starting_sudo_or_rendering_contents() {
    let fixture = Fixture::new();
    fixture.config(json!({"mode": "checkout", "sudo": true, "rules": [
        {"path": "link", "mode": "symlink-directory", "target": "~/mapped"},
        {"path": "settings.tmpl", "template": true, "strip_extension": true}
    ]}));
    fs::create_dir_all(fixture.source.join("overlay/link")).unwrap();
    fs::write(fixture.source.join("overlay/link/file"), "linked").unwrap();
    fs::write(
        fixture.source.join("overlay/settings.tmpl"),
        "{{ missing_template_value }}",
    )
    .unwrap();
    let restricted = fixture.temp.path().join("restricted");
    fs::create_dir(&restricted).unwrap();
    fs::create_dir_all(fixture.source.join("unrelated")).unwrap();
    fs::write(
        fixture.source.join("unrelated/over.yaml"),
        serde_json::to_vec(
            &json!({"sudo": true, "mode": "checkout", "target": restricted.join("target")}),
        )
        .unwrap(),
    )
    .unwrap();
    fixture.commit();
    let index = fs::read(fixture.source.join(".git/index")).unwrap();
    let head = fs::read(fixture.source.join(".git/HEAD")).unwrap();
    fs::set_permissions(&restricted, fs::Permissions::from_mode(0o000)).unwrap();
    for named in [false, true] {
        fixture
            .selected_command("log", named)
            .current_dir(&fixture.target)
            .assert()
            .success()
            .stdout(predicates::str::contains("fixture"));
    }
    fs::set_permissions(&restricted, fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(fixture.starts(), 0);
    assert_eq!(fs::read(fixture.source.join(".git/index")).unwrap(), index);
    assert_eq!(fs::read(fixture.source.join(".git/HEAD")).unwrap(), head);
    assert_eq!(fs::read_dir(&fixture.target).unwrap().count(), 0);
    assert!(!fixture.temp.path().join("state").exists());
}

#[test]
fn target_operations_and_multiple_hooks_share_one_helper_with_real_standard_streams() {
    let fixture = Fixture::new();
    fs::write(fixture.source.join("overlay/file"), "source").unwrap();
    fixture.config(json!({"sudo": true, "hooks": {"post-apply": [
        {"command": "read value; printf 'input=%s home=%s explicit=%s\\n' \"$value\" \"$HOME\" \"$EXPLICIT\"", "sudo": true, "env": {"EXPLICIT": "present"}},
        {"command": "printf 'second=%s\\n' \"$HOME\"", "sudo": true},
        {"command": "printf 'ordinary=%s\\n' \"$HOME\""}
    ]}}));
    let output = fixture
        .command("apply")
        .arg("--no-prompt")
        .env("HOME", "/caller-home")
        .write_stdin("hello\n")
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let output = String::from_utf8(output).unwrap();
    assert!(
        output.contains("input=hello home=/sudo-home explicit=present"),
        "{output}"
    );
    assert!(output.contains("second=/sudo-home"), "{output}");
    assert!(output.contains("ordinary=/caller-home"), "{output}");
    assert_eq!(fixture.starts(), 1);
    assert!(
        fs::read_to_string(&fixture.trace)
            .unwrap()
            .starts_with("-n -b -- ")
    );
    assert_eq!(
        fs::read_link(fixture.target.join("file")).unwrap(),
        fixture.source.join("overlay/file")
    );
    fixture
        .command("unapply")
        .arg("--no-prompt")
        .assert()
        .success();
    assert!(!fixture.target.join("file").exists());
}

#[test]
fn skipped_and_unmarked_hooks_never_start_sudo() {
    let fixture = Fixture::new();
    fixture.config(json!({"hooks": {"post-apply": [
        {"command": "exit 89", "sudo": true, "when": "false"},
        "true"
    ]}}));
    fixture
        .command("apply")
        .arg("--no-prompt")
        .assert()
        .success();
    assert_eq!(fixture.starts(), 0);
}

#[cfg(target_os = "linux")]
#[test]
fn elevated_and_ordinary_hooks_can_read_the_callers_terminal_in_sequence() {
    use std::io::{Read, Write};
    use std::os::fd::{AsRawFd, FromRawFd};
    use std::os::unix::process::CommandExt;
    use std::process::Stdio;
    let fixture = Fixture::new();
    fixture.config(json!({"sudo": true, "hooks": {"post-apply": [
        {"command": "printf 'ROOT_READY\\n'; IFS= read -r value; printf 'ROOT_GOT:%s\\n' \"$value\"", "sudo": true},
        {"command": "printf 'USER_READY\\n'; IFS= read -r value; printf 'USER_GOT:%s\\n' \"$value\""}
    ]}}));
    // A fresh controlling terminal exercises job control without sudo credentials.
    let fd = unsafe { libc::posix_openpt(libc::O_RDWR | libc::O_NOCTTY | libc::O_CLOEXEC) };
    assert!(fd >= 0);
    let mut master = unsafe { fs::File::from_raw_fd(fd) };
    assert_eq!(unsafe { libc::grantpt(fd) }, 0);
    assert_eq!(unsafe { libc::unlockpt(fd) }, 0);
    let mut name = [0_i8; 512];
    assert_eq!(
        unsafe { libc::ptsname_r(fd, name.as_mut_ptr(), name.len()) },
        0
    );
    let path = unsafe { std::ffi::CStr::from_ptr(name.as_ptr()) }
        .to_str()
        .unwrap();
    let slave = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .unwrap();
    let mut selected = fixture.command("apply");
    selected.arg("--no-prompt");
    let mut command = std::process::Command::new(selected.get_program());
    command.args(selected.get_args());
    for (key, value) in selected.get_envs() {
        if let Some(value) = value {
            command.env(key, value);
        } else {
            command.env_remove(key);
        }
    }
    command
        .stdin(Stdio::from(slave.try_clone().unwrap()))
        .stdout(Stdio::from(slave.try_clone().unwrap()))
        .stderr(Stdio::from(slave));
    // SAFETY: the child performs only async-signal-safe session/terminal syscalls before exec.
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() == -1 || libc::ioctl(0, libc::TIOCSCTTY, 0) == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = command.spawn().unwrap();
    drop(command);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let mut output = String::new();
    let mut first = false;
    let mut second = false;
    let status = loop {
        if std::time::Instant::now() > deadline {
            child.kill().unwrap();
            child.wait().unwrap();
            panic!("interactive hook timed out: {output}");
        }
        let mut poll = libc::pollfd {
            fd: master.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: poll borrows one initialized descriptor for the bounded wait.
        if unsafe { libc::poll(&mut poll, 1, 20) } > 0 && poll.revents & libc::POLLIN != 0 {
            let mut bytes = [0_u8; 4096];
            let count = master.read(&mut bytes).unwrap();
            output.push_str(&String::from_utf8_lossy(&bytes[..count]));
        }
        if !first && output.contains("ROOT_READY") {
            master.write_all(b"one\n").unwrap();
            first = true;
        }
        if !second && output.contains("USER_READY") {
            master.write_all(b"two\n").unwrap();
            second = true;
        }
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
    };
    assert!(status.success(), "{output}");
    assert!(output.contains("ROOT_GOT:one"), "{output}");
    assert!(output.contains("USER_GOT:two"), "{output}");
    assert_eq!(fixture.starts(), 1);
}

#[test]
fn dry_runs_never_authenticate_deploy_files_or_run_hooks() {
    let fixture = Fixture::new();
    fixture.config(
        json!({"sudo": true, "hooks": {"post-apply": [{"command": "exit 88", "sudo": true}]}}),
    );
    fs::write(fixture.source.join("overlay/file"), "source").unwrap();
    fixture
        .command("apply")
        .args(["--dry-run", "--no-prompt"])
        .assert()
        .success();
    assert_eq!(fixture.starts(), 0);
    assert!(!fixture.target.join("file").exists());
}

#[rstest::rstest]
#[case(true, true)]
#[case(false, true)]
#[case(true, false)]
#[case(false, false)]
fn sync_preserves_prompt_and_preview_policy_from_selection_to_execution(
    #[case] named: bool,
    #[case] dry_run: bool,
) {
    let fixture = Fixture::new();
    fixture.config(json!({"sudo": true, "mode": "checkout"}));
    fs::write(fixture.source.join("overlay/file"), "initial").unwrap();
    fixture.commit();
    fixture
        .command("apply")
        .arg("--no-prompt")
        .assert()
        .success();
    fs::write(fixture.source.join("overlay/file"), "updated").unwrap();
    fixture.commit();
    fs::write(&fixture.trace, "").unwrap();
    let index = fs::read(fixture.source.join(".git/index")).unwrap();
    let state = fs::read(fixture.temp.path().join("state/over/virtual_checkout.toml")).unwrap();
    let mut command = fixture.selected_command("sync", named);
    command.current_dir(&fixture.target).arg("--no-prompt");
    if dry_run {
        command.arg("--dry-run");
    }
    command.assert().success();
    let trace = fs::read_to_string(&fixture.trace).unwrap();
    assert_eq!(trace.lines().count(), usize::from(!dry_run), "{trace}");
    if !dry_run {
        assert!(trace.starts_with("-n "), "{trace}");
        assert!(trace.contains("read-write"), "{trace}");
    }
    assert_eq!(
        fs::read_to_string(fixture.target.join("file")).unwrap(),
        if dry_run { "initial" } else { "updated" }
    );
    if dry_run {
        assert_eq!(fs::read(fixture.source.join(".git/index")).unwrap(), index);
        assert_eq!(
            fs::read(fixture.temp.path().join("state/over/virtual_checkout.toml")).unwrap(),
            state
        );
    }
}

#[test]
fn sudo_startup_failure_is_not_retried_and_precedes_target_mutation() {
    let fixture = Fixture::new();
    fixture.config(json!({"sudo": true}));
    fs::write(fixture.source.join("overlay/file"), "source").unwrap();
    fs::write(
        fixture.bin.join("sudo"),
        "#!/bin/sh\nprintf 'start\\n' >> \"$FAKE_SUDO_TRACE\"\nexit 1\n",
    )
    .unwrap();
    fixture
        .command("apply")
        .arg("--no-prompt")
        .assert()
        .failure();
    assert_eq!(fixture.starts(), 1);
    assert!(!fixture.target.join("file").exists());
}

#[test]
fn shared_partial_blocks_are_written_before_restrictive_permissions_are_finalized() {
    let fixture = Fixture::new();
    fixture.config(json!({"sudo": true, "permissions": "0444", "uses": ["dependency"]}));
    fs::create_dir_all(fixture.source.join("dependency")).unwrap();
    fs::write(
        fixture.source.join("dependency/over.yaml"),
        "sudo: true\npermissions: '0444'\n",
    )
    .unwrap();
    for (directory, marker) in [("overlay", "first"), ("dependency", "second")] {
        fs::write(
            fixture.source.join(directory).join("settings.partial.yaml"),
            serde_json::to_vec(&json!({
                "target": fixture.target.join("settings"), "marker": marker, "content": marker
            }))
            .unwrap(),
        )
        .unwrap();
    }
    fixture
        .command("apply")
        .arg("--no-prompt")
        .assert()
        .success();
    let content = fs::read_to_string(fixture.target.join("settings")).unwrap();
    assert!(content.contains("first") && content.contains("second"));
    assert_eq!(
        fs::metadata(fixture.target.join("settings"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o444
    );
}

#[test]
fn privileged_partial_files_keep_unrelated_bytes_and_enforce_structured_modes() {
    let fixture = Fixture::new();
    fixture.config(json!({"sudo": true, "permissions": {"mode": "0600"}}));
    fs::write(
        fixture.source.join("overlay/settings.partial.yaml"),
        serde_json::to_vec(&json!({
            "target": fixture.target.join("settings"), "marker": "settings", "content": "managed"
        }))
        .unwrap(),
    )
    .unwrap();
    fs::write(fixture.target.join("settings"), "unrelated\n").unwrap();
    fixture
        .command("apply")
        .arg("--no-prompt")
        .assert()
        .success();
    assert!(
        fs::read_to_string(fixture.target.join("settings"))
            .unwrap()
            .contains("managed")
    );
    assert_eq!(
        fs::metadata(fixture.target.join("settings"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    fixture
        .command("unapply")
        .arg("--no-prompt")
        .assert()
        .success();
    assert_eq!(
        fs::read_to_string(fixture.target.join("settings")).unwrap(),
        "unrelated\n"
    );
}

#[test]
fn elevated_hook_exit_codes_survive_the_helper_protocol() {
    let fixture = Fixture::new();
    fixture.config(json!({"hooks": {"post-apply": [{"command": "exit 37", "sudo": true}]}}));
    fixture
        .command("apply")
        .arg("--no-prompt")
        .assert()
        .code(37);
    assert_eq!(fixture.starts(), 1);
}

#[test]
fn mapped_rendered_targets_use_rule_elevation_while_artifacts_remain_caller_owned() {
    use std::os::unix::fs::MetadataExt;
    let fixture = Fixture::new();
    let target = fixture.target.join("protected/deep/config");
    fixture.config(json!({"rules": [{"path": "config.jinja", "target": target, "template": true, "sudo": true}]}));
    fs::write(
        fixture.source.join("overlay/config.jinja"),
        "rendered {{ 1 + 1 }}\n",
    )
    .unwrap();
    fixture.commit();
    fixture
        .command("apply")
        .arg("--no-prompt")
        .assert()
        .success();
    assert_eq!(fixture.starts(), 1);
    assert_eq!(fs::read_to_string(&target).unwrap(), "rendered 2");
    let artifact = fs::read_link(&target).unwrap();
    // Target elevation must never create root-owned user state or artifact files.
    assert_eq!(
        fs::metadata(artifact).unwrap().uid(),
        fs::metadata(&fixture.source).unwrap().uid()
    );
    fixture.command("status").assert().success();
    fixture.command("diff").assert().success();
    assert_eq!(fixture.starts(), 1);
    fixture
        .command("unapply")
        .arg("--no-prompt")
        .assert()
        .success();
    assert!(!target.exists());
}

#[test]
fn virtual_checkouts_share_target_access_across_apply_inspection_sync_and_unapply() {
    let fixture = Fixture::new();
    fixture.config(
        json!({"sudo": true, "mode": "checkout", "rules": [{"path": "local", "sudo": false}]}),
    );
    fs::write(fixture.source.join("overlay/file"), "first").unwrap();
    fs::write(fixture.source.join("overlay/local"), "local").unwrap();
    fixture.commit();
    fixture
        .command("apply")
        .arg("--no-prompt")
        .assert()
        .success();
    assert_eq!(fixture.starts(), 1);
    assert_eq!(
        fs::read_to_string(fixture.target.join("file")).unwrap(),
        "first"
    );
    fixture.command("status").assert().success();
    fixture.command("diff").assert().success();
    assert_eq!(fixture.starts(), 1);
    fs::write(fixture.source.join("overlay/file"), "second").unwrap();
    fixture.commit();
    fixture
        .command("sync")
        .args(["--no-prompt", "--no-pull", "--no-push", "--pull-only"])
        .assert()
        .success();
    assert_eq!(
        fs::read_to_string(fixture.target.join("file")).unwrap(),
        "second"
    );
    fixture
        .command("unapply")
        .arg("--no-prompt")
        .assert()
        .success();
    assert!(!fixture.target.join("file").exists());
    assert!(!fixture.target.join("local").exists());
}

#[rstest::rstest]
#[case(false)]
#[case(true)]
fn privileged_checkout_diffs_read_tracked_paths_of_projected_and_legacy_targets_without_mutation(
    #[case] legacy: bool,
) {
    let fixture = Fixture::new();
    fixture.config(json!({"sudo": true, "mode": "checkout"}));
    fs::write(fixture.source.join("overlay/file"), "original\n").unwrap();
    fixture.commit();
    fixture
        .command("apply")
        .arg("--no-prompt")
        .assert()
        .success();
    let state_path = fixture.temp.path().join("state/over/virtual_checkout.toml");
    if legacy {
        // Pre-projection deployments own additions throughout their exclusive target tree.
        let mut state: toml::Value =
            toml::from_str(&fs::read_to_string(&state_path).unwrap()).unwrap();
        state["version"] = 2.into();
        let records = state["state"]["checkouts"].as_table_mut().unwrap();
        let key = records.keys().next().unwrap().clone();
        let mut record = records.remove(&key).unwrap();
        record["scope"].as_table_mut().unwrap().remove("projection");
        records.insert(
            fixture
                .target
                .canonicalize()
                .unwrap()
                .to_string_lossy()
                .into_owned(),
            record,
        );
        fs::write(&state_path, toml::to_string(&state).unwrap()).unwrap();
    }
    fs::write(fixture.target.join("file"), "local edit\n").unwrap();
    fs::create_dir(fixture.target.join("untracked")).unwrap();
    fs::write(fixture.target.join("untracked/added"), "target addition\n").unwrap();
    let state = fs::read(&state_path).unwrap();
    let index = fs::read(fixture.source.join(".git/index")).unwrap();
    fs::write(&fixture.trace, "").unwrap();
    let output = fixture
        .command("diff")
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let output = String::from_utf8(output).unwrap();
    assert!(output.contains("+local edit"), "{output}");
    // Even a pre-projection deployment never lists its target to discover additions.
    assert!(!output.contains("+target addition"), "{output}");
    assert_eq!(fixture.starts(), 0);
    assert_eq!(fs::read(&state_path).unwrap(), state);
    assert_eq!(fs::read(fixture.source.join(".git/index")).unwrap(), index);
    assert_eq!(
        fs::read_to_string(fixture.target.join("file")).unwrap(),
        "local edit\n"
    );
}

/// An applied checkout overlay redirecting `etc` with `sudo`, like a system configuration overlay.
fn applied_system_overlay() -> (Fixture, PathBuf) {
    let fixture = Fixture::new();
    let etc = fixture.temp.path().join("etc");
    fs::create_dir_all(&etc).unwrap();
    fixture.config(json!({
        "mode": "checkout",
        "rules": [{"path": "etc", "target": etc, "sudo": true}]
    }));
    fs::create_dir_all(fixture.source.join("overlay/etc")).unwrap();
    fs::write(fixture.source.join("overlay/etc/a.conf"), "one\n").unwrap();
    fixture.commit();
    fixture.command("apply").assert().success();
    fs::write(&fixture.trace, "").unwrap();
    (fixture, etc.join("a.conf"))
}

/// The previews and comparisons taking `--sudo`, with `FILE` standing for the managed target.
#[rstest::rstest]
#[case::diff(&["diff", "overlay"])]
#[case::sync(&["sync", "overlay", "--dry-run"])]
#[case::apply(&["apply", "overlay", "--dry-run"])]
#[case::unapply(&["unapply", "overlay", "--dry-run"])]
#[case::add(&["add", "--overlay", "overlay", "--dry-run", "FILE"])]
#[case::mv(&["mv", "--overlay", "overlay", "--dry-run", "FILE", "FILE.moved"])]
#[case::restore(&["restore", "--overlay", "overlay", "--dry-run", "FILE"])]
fn previews_use_sudo_only_when_asked_and_only_to_read(#[case] arguments: &[&str]) {
    let (fixture, file) = applied_system_overlay();
    // A difference gives `restore` something to preview.
    fs::write(&file, "changed\n").unwrap();
    let preview = |sudo: bool| {
        let mut command = fixture.base_command();
        for argument in arguments {
            command.arg(argument.replace("FILE", &file.to_string_lossy()));
        }
        command.arg("--target").arg(&fixture.target);
        if sudo {
            command.arg("--sudo");
        }
        command.output().unwrap();
        fs::read_to_string(&fixture.trace).unwrap_or_default()
    };

    assert_eq!(preview(false), "", "{arguments:?} started sudo unasked");
    let trace = preview(true);
    assert_eq!(trace.lines().count(), 1, "{arguments:?}: {trace}");
    assert!(trace.trim_end().ends_with(" read-only"), "{trace}");
    assert_eq!(fs::read_to_string(&file).unwrap(), "changed\n");
}

#[test]
fn git_add_preview_uses_sudo_only_when_asked_and_only_to_read() {
    let (fixture, file) = applied_system_overlay();
    let workdir = file.parent().unwrap();
    // `git add` works from a repository below the overlay's mapped target.
    git2::Repository::init(workdir).unwrap();
    let preview = |sudo: bool| {
        let mut command = fixture.base_command();
        command
            .args(["git", "add", "--overlay", "overlay", "--dry-run", "a.conf"])
            .current_dir(workdir)
            .env("HOME", &fixture.target);
        if sudo {
            command.arg("--sudo");
        }
        let output = command.output().unwrap();
        (
            fs::read_to_string(&fixture.trace).unwrap_or_default(),
            String::from_utf8_lossy(&output.stderr).into_owned(),
        )
    };

    let (trace, stderr) = preview(false);
    assert_eq!(trace, "", "{stderr}");
    let (trace, stderr) = preview(true);
    assert_eq!(trace.lines().count(), 1, "{stderr}");
    assert!(trace.trim_end().ends_with(" read-only"), "{trace}");
}
