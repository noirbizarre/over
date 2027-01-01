//! `over sync` brings an applied overlay fully up to date: what `over apply` would add is added,
//! without running `over apply` again (ADR-044).

use std::fs;
use std::path::{Path, PathBuf};

use assert_cmd::Command;
use predicates::prelude::PredicateBooleanExt;
use predicates::str::contains;
use tempfile::TempDir;

mod common;

struct Fixture {
    temp: TempDir,
    source: PathBuf,
    home: PathBuf,
}

impl Fixture {
    /// `laptop` uses `shell`, both in symlink mode, and both are applied.
    fn new() -> Self {
        let fixture = Self::unapplied();
        fixture.apply("laptop");
        fixture
    }

    fn unapplied() -> Self {
        let temp = TempDir::new().unwrap();
        // Git reports physical paths, and the temporary directory is a link on macOS.
        let root = temp.path().canonicalize().unwrap();
        let fixture = Self {
            source: root.join("source"),
            home: root.join("home"),
            temp,
        };
        fs::create_dir_all(&fixture.home).unwrap();
        fixture.write("source/laptop/over.yaml", "uses: [shell]\n");
        fixture.write("source/laptop/.laptoprc", "laptop\n");
        fixture.write("source/shell/over.yaml", "{}\n");
        fixture.write("source/shell/.shellrc", "shell\n");
        git2::Repository::init(&fixture.source).unwrap();
        fixture.commit();
        fixture
    }

    fn write(&self, path: &str, content: &str) {
        let path = self.path(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }

    fn path(&self, path: &str) -> PathBuf {
        self.source.parent().unwrap().join(path)
    }

    /// How over prints a path of the target. Windows does not take the home directory from
    /// `HOME`, so the path is not shortened to `~` there.
    fn shown(&self, name: &str) -> String {
        if cfg!(windows) {
            let path = self.home.join(name).display().to_string();
            path.trim_start_matches(r"\\?\").to_owned()
        } else {
            format!("~/{name}")
        }
    }

    fn commit(&self) {
        common::commit_all(
            &git2::Repository::open(&self.source).unwrap(),
            "source change",
        );
    }

    fn command(&self, verb: &str) -> Command {
        let mut command = Command::cargo_bin("over").unwrap();
        command
            .env("NO_COLOR", "1")
            .env("HOME", &self.home)
            .env("XDG_STATE_HOME", self.path("state"))
            .env("XDG_CACHE_HOME", self.path("cache"))
            .env("GIT_CONFIG_GLOBAL", self.path("gitconfig"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("TRACE", self.path("trace"))
            .arg("--home")
            .arg(&self.source)
            .arg(verb)
            .arg("--target")
            .arg(&self.home);
        command
    }

    fn apply(&self, overlay: &str) {
        self.command("apply")
            .args([overlay, "--no-prompt"])
            .assert()
            .success();
    }

    fn sync(&self) -> Command {
        let mut command = self.command("sync");
        command.args(["laptop", "--no-prompt"]);
        command
    }

    fn trace(&self) -> String {
        fs::read_to_string(self.path("trace")).unwrap_or_default()
    }

    /// A repository with one commit, tagged `v1`, then a second one tagged `v2`.
    fn origin(&self) -> PathBuf {
        let origin = self.path("origin");
        fs::create_dir_all(&origin).unwrap();
        let repo = git2::Repository::init(&origin).unwrap();
        for version in ["v1", "v2"] {
            fs::write(origin.join("version"), version).unwrap();
            common::commit_all(&repo, version);
            let head = repo.head().unwrap().peel_to_commit().unwrap();
            repo.tag_lightweight(version, head.as_object(), false)
                .unwrap();
        }
        origin
    }

    fn declare_repository(&self, origin: &Path, settings: &str) {
        self.write(
            "source/laptop/over.yaml",
            &format!(
                "uses: [shell]\ngit:\n  tool:\n    url: '{}'\n{settings}",
                origin.display()
            ),
        );
        self.commit();
    }

    fn head(&self) -> git2::Oid {
        git2::Repository::open(self.home.join("tool"))
            .unwrap()
            .head()
            .unwrap()
            .target()
            .unwrap()
    }
}

#[test]
fn a_file_added_to_an_applied_overlay_or_to_one_it_uses_is_deployed() {
    let fixture = Fixture::new();
    fixture.write("source/laptop/.new-laptop", "new\n");
    fixture.write("source/shell/.new-shell", "new\n");
    fixture.commit();

    fixture
        .sync()
        .assert()
        .success()
        .stdout(contains("2 added").and(contains(".new-shell (shell)")));

    for name in [".new-laptop", ".new-shell"] {
        assert_eq!(
            fs::read_to_string(fixture.home.join(name)).unwrap(),
            "new\n"
        );
    }
}

#[test]
fn a_sync_with_nothing_to_add_reports_nothing() {
    let fixture = Fixture::new();
    fixture.sync().assert().success().stdout("");
}

#[test]
fn a_managed_block_added_to_an_applied_overlay_is_inserted() {
    let fixture = Fixture::new();
    fs::write(fixture.home.join(".profile"), "mine\n").unwrap();
    fixture.write(
        "source/laptop/profile.partial.yaml",
        "target: '~/.profile'\ncontent: 'export FROM_OVER=1'\n",
    );
    fixture.commit();

    fixture
        .sync()
        .assert()
        .success()
        .stdout(contains("1 added"));

    let profile = fs::read_to_string(fixture.home.join(".profile")).unwrap();
    assert!(profile.starts_with("mine\n") && profile.contains("export FROM_OVER=1"));
}

#[test]
fn a_preview_names_what_would_be_added_and_changes_nothing() {
    let fixture = Fixture::new();
    fixture.write("source/laptop/.new", "new\n");
    fixture.declare_repository(&fixture.origin(), "");

    fixture.sync().arg("--dry-run").assert().success().stdout(
        contains(format!("would add {}", fixture.shown(".new")))
            .and(contains(format!("would clone {}", fixture.shown("tool")))),
    );

    assert!(!fixture.home.join(".new").exists());
    assert!(!fixture.home.join("tool").exists());
}

#[test]
fn nothing_is_added_to_the_target_in_the_push_direction() {
    let fixture = Fixture::new();
    fixture.write("source/laptop/.new", "new\n");
    fixture.commit();
    fixture.sync().arg("--push-only").assert().success();
    assert!(!fixture.home.join(".new").exists());
}

#[test]
fn an_overlay_that_was_never_applied_is_refused_even_when_its_files_already_exist() {
    let fixture = Fixture::unapplied();
    // The user's own file is not a sign that the overlay was applied.
    fs::write(fixture.home.join(".laptoprc"), "mine\n").unwrap();
    fixture
        .sync()
        .assert()
        .failure()
        .stdout(contains("not applied yet").and(contains("over apply laptop")));
    assert!(!fixture.home.join(".shellrc").exists());
}

#[test]
fn an_overlay_missing_from_the_applied_list_is_recognized_by_its_links() {
    let fixture = Fixture::new();
    // The list is a cache that can be deleted at any time (ADR-034).
    fs::remove_dir_all(fixture.path("cache")).unwrap();
    fixture.write("source/laptop/.new", "new\n");
    fixture.commit();
    fixture.sync().assert().success();
    assert!(fixture.home.join(".new").exists());
}

#[test]
fn syncing_all_overlays_leaves_out_those_that_are_not_applied() {
    let fixture = Fixture::new();
    fixture.write("source/other/over.yaml", "{}\n");
    fixture.write("source/other/.other", "other\n");
    fixture.write("source/laptop/.new", "new\n");
    fixture.commit();
    fixture
        .command("sync")
        .args(["--all", "--no-prompt"])
        .assert()
        .success()
        .stdout(contains("1 overlay(s) are not applied"));
    assert!(fixture.home.join(".new").exists());
    assert!(!fixture.home.join(".other").exists());
}

#[test]
fn a_file_in_the_way_is_reported_and_kept_while_the_others_are_deployed() {
    let fixture = Fixture::new();
    fs::write(fixture.home.join(".taken"), "mine\n").unwrap();
    fixture.write("source/laptop/.taken", "overlay\n");
    fixture.write("source/laptop/.free", "overlay\n");
    fixture.write("source/shell/.later", "overlay\n");
    fixture.commit();

    fixture.sync().assert().failure().stdout(
        contains(format!("{} already exists", fixture.shown(".taken"))).and(contains("2 added")),
    );

    assert_eq!(
        fs::read_to_string(fixture.home.join(".taken")).unwrap(),
        "mine\n"
    );
    assert!(fixture.home.join(".free").exists());
    assert!(fixture.home.join(".later").exists());
}

#[test]
fn a_new_overlay_in_uses_is_not_applied_without_an_answer() {
    let fixture = Fixture::new();
    fixture.write(
        "source/fonts/over.yaml",
        "hooks: {pre-sync: ['echo pre >> \"$TRACE\"'], post-sync: ['echo post >> \"$TRACE\"']}\n",
    );
    fixture.write("source/fonts/.fonts", "fonts\n");
    fixture.write("source/laptop/over.yaml", "uses: [shell, fonts]\n");
    fixture.write("source/laptop/.new", "new\n");
    fixture.commit();

    fixture
        .sync()
        .assert()
        .failure()
        .stdout(contains("used by laptop but not applied yet").and(contains("over apply fonts")));

    assert!(!fixture.home.join(".fonts").exists());
    assert!(fixture.home.join(".new").exists());
    assert_eq!(
        fixture.trace(),
        "",
        "its hooks must wait until it is applied"
    );
}

/// Run a sync in a terminal, answering each prompt that contains the given text.
#[cfg(unix)]
fn sync_in_terminal(fixture: &Fixture, answers: &[(&str, &str)]) -> std::process::Output {
    let variable = |name: &str, path: PathBuf| format!("{name}={}", path.display());
    std::process::Command::new("python3")
        .args(["-c", include_str!("fixtures/age-pty.py")])
        .arg(serde_json::to_string(answers).unwrap())
        // Set for over only: a version manager providing python3 needs the real home.
        .arg("/usr/bin/env")
        .args(["NO_COLOR=1", "GIT_CONFIG_NOSYSTEM=1"])
        .args([
            variable("HOME", fixture.home.clone()),
            variable("XDG_STATE_HOME", fixture.path("state")),
            variable("XDG_CACHE_HOME", fixture.path("cache")),
            variable("GIT_CONFIG_GLOBAL", fixture.path("gitconfig")),
            variable("TRACE", fixture.path("trace")),
        ])
        .arg(assert_cmd::cargo::cargo_bin!("over"))
        .arg("--home")
        .arg(&fixture.source)
        .args(["sync", "laptop", "--target"])
        .arg(&fixture.home)
        .output()
        .unwrap()
}

/// `laptop` starts to use `fonts`, which is not applied. Every overlay traces its hooks.
#[cfg(unix)]
fn with_a_new_overlay() -> Fixture {
    let fixture = Fixture::new();
    let hooks = |name: &str| {
        format!(
            "hooks: {{post-apply: ['echo {name}:apply >> \"$TRACE\"'], post-sync: ['echo {name}:sync >> \"$TRACE\"']}}\n"
        )
    };
    fixture.write("source/over.yaml", &hooks("root"));
    fixture.write("source/fonts/over.yaml", &hooks("fonts"));
    fixture.write("source/fonts/.fonts", "fonts\n");
    fixture.write(
        "source/laptop/over.yaml",
        &format!("uses: [shell, fonts]\n{}", hooks("laptop")),
    );
    fixture.commit();
    fixture
}

#[cfg(unix)]
#[test]
fn accepting_a_new_overlay_applies_it_and_runs_its_post_apply_hooks_once() {
    let fixture = with_a_new_overlay();
    let output = sync_in_terminal(&fixture, &[("not applied yet", "y")]);
    assert!(output.status.success(), "{output:?}");
    assert!(fixture.home.join(".fonts").exists());
    let synced = "root:sync\nfonts:sync\nlaptop:sync\n";
    assert_eq!(fixture.trace(), format!("fonts:apply\n{synced}"));

    // It is applied now: no question, and no post-apply hooks.
    fixture.sync().assert().success();
    assert_eq!(fixture.trace(), format!("fonts:apply\n{synced}{synced}"));
}

#[cfg(unix)]
#[test]
fn declining_a_new_overlay_leaves_it_out_without_failing_the_sync() {
    let fixture = with_a_new_overlay();
    let output = sync_in_terminal(&fixture, &[("not applied yet", "n")]);
    assert!(output.status.success(), "{output:?}");
    assert!(!fixture.home.join(".fonts").exists());
    assert_eq!(fixture.trace(), "root:sync\nlaptop:sync\n");
}

#[test]
fn files_added_to_an_applied_overlay_run_post_sync_but_not_post_apply() {
    let fixture = Fixture::unapplied();
    fixture.write(
        "source/laptop/over.yaml",
        "uses: [shell]\nhooks: {post-apply: ['echo apply >> \"$TRACE\"'], post-sync: ['echo sync >> \"$TRACE\"']}\n",
    );
    // Hooks run only from a repository with a root descriptor.
    fixture.write("source/over.yaml", "{}\n");
    fixture.commit();
    fixture.apply("laptop");
    assert_eq!(fixture.trace(), "apply\n");

    fixture.write("source/laptop/.new", "new\n");
    fixture.commit();
    fixture.sync().assert().success();
    fixture.sync().assert().success();
    assert_eq!(fixture.trace(), "apply\nsync\nsync\n");
}

#[test]
fn install_hooks_run_only_on_request_and_around_the_deployment() {
    let fixture = Fixture::new();
    fixture.write(
        "source/over.yaml",
        "hooks: {install: ['echo root >> \"$TRACE\"'], post-install: ['echo done >> \"$TRACE\"']}\n",
    );
    fixture.write(
        "source/laptop/over.yaml",
        "uses: [shell]\nhooks: {install: ['cat \"$HOME/.packages\" >> \"$TRACE\"']}\n",
    );
    fixture.write("source/laptop/.packages", "packages\n");
    fixture.commit();
    fixture.sync().assert().success();
    assert_eq!(fixture.trace(), "");
    // The overlay hook reads a deployed file, so it proves the order.
    fixture.sync().arg("--install").assert().success();
    assert_eq!(fixture.trace(), "root\npackages\ndone\n");
}

#[test]
fn a_repository_added_to_an_applied_overlay_is_cloned() {
    let fixture = Fixture::new();
    fixture.declare_repository(&fixture.origin(), "");
    fixture
        .sync()
        .assert()
        .success()
        .stdout(contains(format!("added: {}", fixture.shown("tool"))));
    assert!(fixture.home.join("tool/.git").exists());
}

#[test]
fn a_repository_that_cannot_be_cloned_does_not_hold_back_the_files() {
    let fixture = Fixture::new();
    fixture.write("source/laptop/.new", "new\n");
    fixture.declare_repository(&fixture.path("missing"), "");
    fixture
        .sync()
        .assert()
        .failure()
        .stdout(contains("failed to clone"));
    assert!(fixture.home.join(".new").exists());
    assert!(!fixture.home.join("tool").exists());
}

#[test]
fn settings_added_to_a_declared_repository_are_applied() {
    let fixture = Fixture::new();
    let origin = fixture.origin();
    fixture.declare_repository(&origin, "");
    fixture.sync().assert().success();
    fixture.declare_repository(&origin, "    config: {user.email: me@example.com}\n");
    fixture.sync().assert().success();
    let repo = git2::Repository::open(fixture.home.join("tool")).unwrap();
    assert_eq!(
        repo.config().unwrap().get_string("user.email").unwrap(),
        "me@example.com"
    );
}

#[test]
fn a_changed_tag_moves_a_clean_repository_and_leaves_a_modified_one() {
    let fixture = Fixture::new();
    let origin = fixture.origin();
    fixture.declare_repository(&origin, "    tag: v1\n");
    fixture.sync().assert().success();
    let first = fixture.head();

    fs::write(fixture.home.join("tool/version"), "my edit").unwrap();
    fixture.declare_repository(&origin, "    tag: v2\n");
    fixture
        .sync()
        .assert()
        .failure()
        .stdout(contains("uncommitted changes"));
    assert_eq!(fixture.head(), first);
    assert_eq!(
        fs::read_to_string(fixture.home.join("tool/version")).unwrap(),
        "my edit"
    );

    fs::write(fixture.home.join("tool/version"), "v1").unwrap();
    fixture.sync().assert().success();
    assert_ne!(fixture.head(), first);
    assert_eq!(
        fs::read_to_string(fixture.home.join("tool/version")).unwrap(),
        "v2"
    );
}

#[test]
fn a_commit_that_is_on_no_branch_keeps_a_changed_tag_from_moving_the_repository() {
    let fixture = Fixture::new();
    let origin = fixture.origin();
    fixture.declare_repository(&origin, "    tag: v1\n");
    fixture.sync().assert().success();
    fs::write(fixture.home.join("tool/version"), "my commit").unwrap();
    common::commit_all(
        &git2::Repository::open(fixture.home.join("tool")).unwrap(),
        "local work",
    );
    let local = fixture.head();
    fixture.declare_repository(&origin, "    tag: v2\n");
    fixture
        .sync()
        .assert()
        .failure()
        .stdout(contains("on no branch"));
    assert_eq!(fixture.head(), local);
}

#[test]
fn a_checkout_overlay_and_a_linked_one_can_share_a_target_across_applies_and_syncs() {
    let fixture = Fixture::unapplied();
    fixture.write("source/laptop/over.yaml", "uses: [shell]\nmode: checkout\n");
    fixture.commit();
    fixture.apply("laptop");
    // The directory both share belongs to a checkout of the other overlay.
    fixture.apply("laptop");
    fixture.write("source/laptop/.in-checkout", "new\n");
    fixture.write("source/shell/.linked", "new\n");
    fixture.commit();
    fixture.sync().assert().success();
    assert!(!fixture.home.join(".in-checkout").is_symlink());
    assert!(fixture.home.join(".in-checkout").exists());
    assert!(fixture.home.join(".linked").is_symlink() || cfg!(windows));
    // Keeps the temporary directory alive until the last assertion.
    drop(fixture.temp);
}
