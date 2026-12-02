//! Exercise config round-tripping through real CLI dispatch with isolated Git configuration.

use std::fs;
use std::path::PathBuf;

use assert_cmd::Command;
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
}
