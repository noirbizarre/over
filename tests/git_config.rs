//! Exercise config round-tripping through real CLI dispatch with isolated Git configuration.

use std::fs;
use std::path::PathBuf;

use assert_cmd::Command;
use predicates::prelude::PredicateBooleanExt;
use predicates::str::contains;
use rstest::rstest;

struct Fixture {
    directory: tempfile::TempDir,
    repo: git2::Repository,
    descriptor: PathBuf,
}

impl Fixture {
    fn new(extension: &str) -> Self {
        let directory = tempfile::tempdir().unwrap();
        let repo = git2::Repository::init(directory.path().join("host")).unwrap();
        let source = directory.path().join("source/ov");
        fs::create_dir_all(&source).unwrap();
        let descriptor = source.join(format!("over.{extension}"));
        let target = repo.workdir().unwrap().to_string_lossy();
        let value = serde_json::json!({
            "target": target,
            "git_config": { "ignore": ["marker.*"] },
            "git": { "url": "https://example.org/source", "config_ignore": ["worktrunk.*"] }
        });
        let text = if extension == "toml" {
            toml::to_string(&value).unwrap()
        } else {
            noyalib::compat::serde_yaml::to_string(&value).unwrap()
        };
        fs::write(&descriptor, text).unwrap();
        fs::write(
            directory.path().join("global"),
            "[global-only]\nkey = excluded\n",
        )
        .unwrap();
        Self {
            directory,
            repo,
            descriptor,
        }
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(assert_cmd::cargo::cargo_bin!("over"));
        command
            .current_dir(self.repo.workdir().unwrap())
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", self.directory.path().join("global"))
            .env("NO_COLOR", "1")
            .arg("--home")
            .arg(self.directory.path().join("source"))
            .args(["git", "config"])
            .args(args)
            .args(["--overlay", "ov"]);
        command
    }

    #[cfg(target_os = "linux")]
    fn select(&self, operation: &str, keys: &str) -> std::process::Output {
        // Choisir reads its controlling terminal; pipes cannot exercise keyboard selection.
        let driver = r#"
import errno, fcntl, os, pty, select, signal, struct, sys, time, tty
pid, fd = pty.fork()
if pid == 0:
    os.execv(sys.argv[2], sys.argv[2:])
tty.setraw(fd)
fcntl.ioctl(fd, 0x5414, struct.pack('HHHH', 40, 120, 0, 0))
deadline = time.monotonic() + 20
output = b''
sent = False
while time.monotonic() < deadline:
    if select.select([fd], [], [], 0.1)[0]:
        try:
            block = os.read(fd, 65536)
        except OSError as error:
            if error.errno == errno.EIO:
                break
            raise
        if not block:
            break
        output += block
        if not sent and b'Select sections' in output and b'confirm' in output:
            os.write(fd, sys.argv[1].encode())
            sent = True
else:
    os.kill(pid, signal.SIGKILL)
    raise RuntimeError('config selector timed out: ' + repr(output))
_, status = os.waitpid(pid, 0)
sys.stdout.buffer.write(output)
sys.exit(os.waitstatus_to_exitcode(status))
"#;
        Command::new("python3")
            .current_dir(self.repo.workdir().unwrap())
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", self.directory.path().join("global"))
            .env("NO_COLOR", "1")
            .env("TERM", "xterm")
            .args(["-c", driver, keys])
            .arg(assert_cmd::cargo::cargo_bin!("over"))
            .arg("--home")
            .arg(self.directory.path().join("source"))
            .args([
                "git",
                "config",
                operation,
                "--patch",
                "user.*",
                "--overlay",
                "ov",
            ])
            .output()
            .unwrap()
    }
}

#[rstest]
#[case("toml")]
#[case("yaml")]
fn selected_settings_round_trip_through_add_set_append_diff_and_remove(#[case] extension: &str) {
    let fixture = Fixture::new(extension);
    let mut config = fixture.repo.config().unwrap();
    config.set_str("wipe.command", "before").unwrap();
    fixture
        .command(&["diff", "wipe.*"])
        .assert()
        .success()
        .stdout(contains("+wipe.command = before"));
    fixture.command(&["add", "wipe.*"]).assert().success();
    fixture
        .command(&["diff", "wipe.*"])
        .assert()
        .success()
        .stdout("");
    fixture
        .command(&["set", "wipe.command", "changed"])
        .assert()
        .success();
    assert_eq!(
        fixture
            .repo
            .config()
            .unwrap()
            .get_string("wipe.command")
            .unwrap(),
        "changed"
    );
    fixture
        .command(&["set", "wipe.command", "again", "--append"])
        .assert()
        .success();
    let config = fixture.repo.config().unwrap();
    let mut entries = config.multivar("wipe.command", None).unwrap();
    let mut values = Vec::new();
    while let Some(entry) = entries.next() {
        values.push(entry.unwrap().value().unwrap().to_owned());
    }
    assert_eq!(values, ["changed", "again"]);
    fixture
        .command(&["diff", "wipe.*"])
        .assert()
        .success()
        .stdout("");
    // Appending the same last value must add an occurrence, not be mistaken for a no-op.
    fixture
        .command(&["set", "wipe.command", "again", "--append"])
        .assert()
        .success();
    fixture
        .command(&["diff", "wipe.*"])
        .assert()
        .success()
        .stdout("");
    let config = fixture.repo.config().unwrap();
    let mut entries = config.multivar("wipe.command", None).unwrap();
    let mut count = 0;
    while let Some(entry) = entries.next() {
        entry.unwrap();
        count += 1;
    }
    assert_eq!(count, 3);
    fixture
        .command(&["rm", "wipe.*", "--keep-local"])
        .assert()
        .success();
    assert!(
        fixture
            .repo
            .config()
            .unwrap()
            .get_string("wipe.command")
            .is_ok()
    );
    fixture.command(&["add", "wipe.*"]).assert().success();
    fixture.command(&["rm", "wipe.*"]).assert().success();
    assert!(
        fixture
            .repo
            .config()
            .unwrap()
            .get_string("wipe.command")
            .is_err()
    );
}

#[test]
fn dry_run_ignored_patterns_and_noninteractive_errors_never_change_configuration() {
    let fixture = Fixture::new("toml");
    let mut config = fixture.repo.config().unwrap();
    config.set_str("worktrunk.marker", "ignore").unwrap();
    config.set_str("marker.key", "ignore").unwrap();
    config.set_str("wipe.command", "include").unwrap();
    let before = fs::read(&fixture.descriptor).unwrap();
    let live_before = fs::read(fixture.repo.path().join("config")).unwrap();
    fixture
        .command(&["add", "--all", "--dry-run"])
        .assert()
        .success()
        .stdout(contains("wipe.command"));
    assert_eq!(fs::read(&fixture.descriptor).unwrap(), before);
    assert_eq!(
        fs::read(fixture.repo.path().join("config")).unwrap(),
        live_before
    );
    fixture
        .command(&["add"])
        .assert()
        .failure()
        .stderr(contains("requires a terminal"));
    fixture
        .command(&["rm"])
        .assert()
        .failure()
        .stderr(contains("specify keys"));
    fixture
        .command(&["add", "["])
        .assert()
        .failure()
        .stderr(contains("invalid Git key pattern"));
    fixture
        .command(&["add", "missing.*"])
        .assert()
        .failure()
        .stderr(contains("no settings match"));
    fixture
        .command(&["set", "invalid", "value"])
        .assert()
        .failure();
    fixture
        .command(&["set", "over.overlay", "bad"])
        .assert()
        .failure();
    assert_eq!(fs::read(&fixture.descriptor).unwrap(), before);
    assert_eq!(
        fs::read(fixture.repo.path().join("config")).unwrap(),
        live_before
    );
    fixture.command(&["add", "--all"]).assert().success();
    let descriptor = fs::read_to_string(&fixture.descriptor).unwrap();
    assert!(descriptor.contains("wipe.command"));
    assert!(!descriptor.contains("worktrunk.marker"));
    assert!(!descriptor.contains("marker.key"));
    assert!(!descriptor.contains("global-only"));
    fixture
        .command(&["add", "marker.*", "--no-ignore"])
        .assert()
        .success();
    assert!(
        fs::read_to_string(&fixture.descriptor)
            .unwrap()
            .contains("marker.key")
    );
    assert!(
        fixture
            .repo
            .config()
            .unwrap()
            .get_string("over.overlay")
            .is_err()
    );
}

#[rstest]
#[case("toml")]
#[case("yaml")]
fn editing_configuration_preserves_the_original_document_and_live_layout(#[case] extension: &str) {
    let fixture = Fixture::new(extension);
    let target = serde_json::to_string(&fixture.repo.workdir().unwrap().to_string_lossy()).unwrap();
    let original = if extension == "toml" {
        format!(
            "# schema header\r\ntarget  = {target} # destination\r\n\r\n[git]\r\nurl = 'https://example.org/source'\r\n[git.config]\r\n[git.config.user]\r\nname  = 'Old' # identity\r\n[git.config.core]\r\neditor = 'vim' # keep"
        )
    } else {
        format!(
            "# schema header\r\ntarget: {target} # destination\r\n\r\ngit:\r\n  url: 'https://example.org/source'\r\n  config:\r\n    user:\r\n      name: 'Old' # identity\r\n    core:\r\n      editor: 'vim' # keep"
        )
    };
    fs::write(&fixture.descriptor, &original).unwrap();
    let live_path = fixture.repo.path().join("config");
    let live = fs::read_to_string(&live_path).unwrap()
        + "# user settings\r\n[user]\r\n  name  = Old # identity\r\n[other]\r\n  value = untouched";
    fs::write(&live_path, &live).unwrap();
    fixture
        .command(&["set", "user.name", "New"])
        .assert()
        .success();
    let expected = original.replace("'Old'", "'New'");
    assert_eq!(fs::read_to_string(&fixture.descriptor).unwrap(), expected);
    assert_eq!(
        fs::read_to_string(&live_path).unwrap(),
        live.replace("= Old", "= New")
    );
    fixture.command(&["add", "user.name"]).assert().success();
    assert_eq!(fs::read_to_string(&fixture.descriptor).unwrap(), expected);
    fixture.command(&["add", "other.value"]).assert().success();
    let added = fs::read_to_string(&fixture.descriptor).unwrap();
    assert!(added.contains("# schema header\r\n"));
    assert!(added.contains("# keep"));
    assert!(!added.ends_with('\n'));
    fixture
        .command(&["rm", "other.value", "--keep-local"])
        .assert()
        .success();
    assert_eq!(fs::read_to_string(&fixture.descriptor).unwrap(), expected);
    assert_eq!(
        fs::read_to_string(&live_path).unwrap(),
        live.replace("= Old", "= New")
    );
}

#[test]
fn worktree_scope_updates_private_values_from_linked_worktree_dispatch() {
    let fixture = Fixture::new("toml");
    let mut descriptor: toml::Value =
        toml::from_str(&fs::read_to_string(&fixture.descriptor).unwrap()).unwrap();
    descriptor["git"].as_table_mut().unwrap().insert(
        "worktrees".into(),
        toml::Value::Table(toml::map::Map::from_iter([(
            "feature".into(),
            toml::Value::String("feature".into()),
        )])),
    );
    fs::write(&fixture.descriptor, toml::to_string(&descriptor).unwrap()).unwrap();
    let tree = fixture
        .repo
        .find_tree(fixture.repo.index().unwrap().write_tree().unwrap())
        .unwrap();
    let signature = git2::Signature::now("Test", "test@example.org").unwrap();
    let oid = fixture
        .repo
        .commit(Some("HEAD"), &signature, &signature, "initial", &tree, &[])
        .unwrap();
    fixture
        .repo
        .branch("feature", &fixture.repo.find_commit(oid).unwrap(), false)
        .unwrap();
    let branch = fixture.repo.find_reference("refs/heads/feature").unwrap();
    let mut options = git2::WorktreeAddOptions::new();
    options.reference(Some(&branch));
    let linked = fixture.directory.path().join("linked");
    fixture
        .repo
        .worktree("feature", &linked, Some(&options))
        .unwrap();
    fixture
        .repo
        .config()
        .unwrap()
        .set_bool("extensions.worktreeConfig", true)
        .unwrap();
    let before = fs::read(fixture.repo.commondir().join("config")).unwrap();
    fixture
        .command(&["set", "user.name", "private", "--worktree"])
        .current_dir(&linked)
        .assert()
        .success();
    fixture
        .command(&["diff", "user.*", "--worktree"])
        .current_dir(&linked)
        .assert()
        .success()
        .stdout("");
    assert_eq!(
        fs::read(fixture.repo.commondir().join("config")).unwrap(),
        before
    );
    let linked_repo = git2::Repository::open(&linked).unwrap();
    let mut private = git2::Config::open(&linked_repo.path().join("config.worktree")).unwrap();
    private.set_str("color.ui", "always").unwrap();
    private.set_str("user.name", "changed").unwrap();
    fixture
        .command(&["diff", "user.*", "--worktree"])
        .current_dir(&linked)
        .assert()
        .success()
        .stdout(contains("\u{1b}[").and(contains("user.name = changed")));
}

#[test]
fn configured_tools_receive_directional_inputs_and_leave_configuration_untouched() {
    let fixture = Fixture::new("toml");
    fixture
        .command(&["set", "wipe.command", "declared"])
        .assert()
        .success();
    let mut config = fixture.repo.config().unwrap();
    config.set_str("wipe.command", "live").unwrap();
    let marker = fixture.directory.path().join("inputs");
    config.set_str("diff.tool", "inspect").unwrap();
    config.set_bool("difftool.prompt", false).unwrap();
    config.set_bool("difftool.trustExitCode", true).unwrap();
    config
        .set_str(
            "difftool.inspect.cmd",
            &format!(
                "printf '%s\\n' \"$LOCAL\" \"$REMOTE\" > '{}'; cat \"$LOCAL\" \"$REMOTE\"",
                marker.display()
            ),
        )
        .unwrap();
    fixture
        .command(&["diff", "wipe.*"])
        .assert()
        .success()
        .stdout(contains("-wipe.command = declared").and(contains("+wipe.command = live")));
    assert!(!marker.exists());
    let descriptor = fs::read(&fixture.descriptor).unwrap();
    let live = fs::read(fixture.repo.path().join("config")).unwrap();
    fixture
        .command(&["diff", "wipe.*", "--difftool"])
        .assert()
        .success()
        .stdout("wipe.command = declared\nwipe.command = live\n");
    for path in fs::read_to_string(&marker).unwrap().lines() {
        assert!(!std::path::Path::new(path).exists());
    }
    assert_eq!(fs::read(&fixture.descriptor).unwrap(), descriptor);
    assert_eq!(fs::read(fixture.repo.path().join("config")).unwrap(), live);
    config
        .set_str(
            "difftool.inspect.cmd",
            &format!(
                "printf '%s\\n' \"$LOCAL\" \"$REMOTE\" > '{}'; exit 1",
                marker.display()
            ),
        )
        .unwrap();
    fixture
        .command(&["diff", "wipe.*", "--difftool"])
        .assert()
        .failure()
        .stderr(contains("Git config diff presentation failed"));
    for path in fs::read_to_string(&marker).unwrap().lines() {
        assert!(!std::path::Path::new(path).exists());
    }
    config
        .set_str("diff.external", "printf 'EXTERNAL-DIFF\\n'")
        .unwrap();
    fixture
        .command(&["diff", "wipe.*"])
        .assert()
        .success()
        .stdout("EXTERNAL-DIFF\n");
}

#[rstest]
#[case("\n", "\\n")]
#[case("\t", "\\t")]
#[case("\u{1b}", "\\u{1b}")]
fn literal_escapes_do_not_hide_changes_from_control_characters(
    #[case] declared: &str,
    #[case] live: &str,
) {
    let fixture = Fixture::new("toml");
    fixture
        .command(&["set", "wipe.command", declared])
        .assert()
        .success();
    fixture
        .repo
        .config()
        .unwrap()
        .set_str("wipe.command", live)
        .unwrap();
    let output = fixture
        .command(&["diff", "wipe.*"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let text = String::from_utf8(output).unwrap();
    assert!(text.contains("-wipe.command = "), "{text}");
    assert!(text.contains("+wipe.command = "), "{text}");
    assert!(!text.contains('\u{1b}'));
}

#[cfg(target_os = "linux")]
#[test]
fn interactive_diff_uses_git_colors_and_pager_precedence_but_pipes_do_not_page() {
    let fixture = Fixture::new("toml");
    let mut config = fixture.repo.config().unwrap();
    config.set_str("wipe.command", "live").unwrap();
    config
        .set_str("core.pager", "printf 'CORE-PAGER\\n'; cat")
        .unwrap();
    config
        .set_str("pager.diff", "printf 'DIFF-PAGER\\n'; cat")
        .unwrap();
    config.set_str("color.ui", "auto").unwrap();
    fixture
        .command(&["diff", "wipe.*"])
        .env_remove("GIT_PAGER")
        .assert()
        .success()
        .stdout(
            contains("+wipe.command = live")
                .and(contains("PAGER").not())
                .and(contains("\u{1b}[").not()),
        );
    let quote =
        |path: &std::path::Path| format!("'{}'", path.to_str().unwrap().replace('\'', "'\\''"));
    let shell = format!(
        "{} --home {} git config diff 'wipe.*' --overlay ov",
        quote(std::path::Path::new(assert_cmd::cargo::cargo_bin!("over"))),
        quote(&fixture.directory.path().join("source"))
    );
    Command::new("script")
        .current_dir(fixture.repo.workdir().unwrap())
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", fixture.directory.path().join("global"))
        .env_remove("GIT_PAGER")
        .env_remove("NO_COLOR")
        .env("TERM", "xterm")
        .args(["-q", "-e", "-c", &shell, "/dev/null"])
        .assert()
        .success()
        .stdout(
            contains("DIFF-PAGER")
                .and(contains("CORE-PAGER").not())
                .and(contains("\u{1b}[")),
        );
}

#[cfg(target_os = "linux")]
#[rstest]
#[case("add")]
#[case("rm")]
fn interactive_section_selection_publishes_only_checked_keys_and_summarizes_without_values(
    #[case] operation: &str,
) {
    let fixture = Fixture::new("toml");
    let mut config = fixture.repo.config().unwrap();
    config.set_str("user.email", "private@example.org").unwrap();
    config.set_str("user.name", "Private Name").unwrap();
    if operation == "rm" {
        fixture.command(&["add", "user.*"]).assert().success();
    }
    let descriptor = fs::read(&fixture.descriptor).unwrap();
    let live = fs::read(fixture.repo.path().join("config")).unwrap();
    let cancelled = fixture.select(operation, " \x1b");
    assert!(!cancelled.status.success());
    assert_eq!(fs::read(&fixture.descriptor).unwrap(), descriptor);
    assert_eq!(fs::read(fixture.repo.path().join("config")).unwrap(), live);
    // Select the whole section, then exclude its first key before accepting.
    let output = fixture.select(operation, " \x1b[B \r");
    let text = String::from_utf8_lossy(&output.stdout).replace('\r', "");
    assert!(
        output.status.success(),
        "{text}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let (_, completion) = text.rsplit_once("[user]\n  name\n").expect(&text);
    assert!(!completion.contains("Private Name"));
    assert!(!completion.contains("private@example.org"));
    assert!(!completion.contains("managed"));
    let descriptor = fs::read_to_string(&fixture.descriptor).unwrap();
    if operation == "add" {
        assert!(descriptor.contains("user.name"));
        assert!(!descriptor.contains("user.email"));
        assert_eq!(fs::read(fixture.repo.path().join("config")).unwrap(), live);
    } else {
        assert!(!descriptor.contains("user.name"));
        assert!(descriptor.contains("user.email"));
        // Inspect only the file under test, not the developer's inherited identity.
        let local = git2::Config::open(&fixture.repo.path().join("config")).unwrap();
        assert!(local.get_string("user.name").is_err());
        assert_eq!(
            fixture
                .repo
                .config()
                .unwrap()
                .get_string("user.email")
                .unwrap(),
            "private@example.org"
        );
    }
}
