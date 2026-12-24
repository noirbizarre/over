#![cfg(unix)]
#![allow(deprecated)] // Fixtures use existing X25519 recipient formats.

mod common;

use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};

use assert_cmd::Command;
use predicates::prelude::PredicateBooleanExt;
use predicates::str::contains;
use rstest::rstest;
use tempfile::TempDir;

struct Fixture {
    temp: TempDir,
    source: PathBuf,
    home: PathBuf,
    target: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        Self::with_paths(&[])
    }

    fn with_paths(paths: &[&str]) -> Self {
        let temp = TempDir::new().unwrap();
        let source = temp.path().join("source");
        let home = temp.path().join("home");
        let target = home.join("checkout");
        fs::create_dir_all(source.join("ov")).unwrap();
        fs::write(source.join("ov/file"), "original").unwrap();
        for path in paths {
            let path = source.join("ov").join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, "original").unwrap();
        }
        fs::write(source.join("sibling"), "sibling original").unwrap();
        fs::write(
            source.join("ov/over.yaml"),
            "target: ~/checkout\nmode: checkout\n",
        )
        .unwrap();
        symlink("file", source.join("ov/link")).unwrap();
        symlink("sibling", source.join("outside-link")).unwrap();
        let repo = git2::Repository::init(&source).unwrap();
        repo.config().unwrap().set_str("user.name", "Test").unwrap();
        repo.config()
            .unwrap()
            .set_str("user.email", "test@example.com")
            .unwrap();
        let mut index = repo.index().unwrap();
        index
            .add_all(["*"], git2::IndexAddOption::DEFAULT, None)
            .unwrap();
        index.write().unwrap();
        commit_index(&repo);
        // A gitlink only records a commit ID. Using an existing commit avoids
        // needing a remote or an external git process to construct the fixture.
        let mut module = index.get_path(Path::new("ov/file"), 0).unwrap();
        module.path = b"ov/module".to_vec();
        module.mode = 0o160000;
        module.id = repo.head().unwrap().target().unwrap();
        index.add(&module).unwrap();
        index.write().unwrap();
        fs::create_dir(source.join("ov/module")).unwrap();
        commit_index(&repo);
        Self {
            temp,
            source,
            home,
            target,
        }
    }

    fn command(&self, command: &str) -> Command {
        let mut cmd = Command::cargo_bin("over").unwrap();
        cmd.env("XDG_STATE_HOME", self.temp.path().join("state"))
            .env("GIT_CONFIG_GLOBAL", self.temp.path().join("gitconfig"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .arg("--home")
            .arg(&self.source)
            .arg(command);
        if command == "unapply" {
            cmd.arg("--yes");
        }
        cmd
    }

    fn apply(&self) {
        self.command("apply")
            .args(["ov", "--no-prompt", "--target"])
            .arg(&self.home)
            .assert()
            .success();
    }

    fn add(&self) {
        self.command("add")
            .args(["--overlay", "ov", "--target"])
            .arg(&self.home)
            .arg(&self.target)
            .assert()
            .success();
    }

    fn commit_command(&self) -> Command {
        let mut cmd = self.command("commit");
        // The target root comes from the recorded checkout, so no `--target`
        // is passed; operands are chosen by each test.
        // Relative operands name checkout files, so run from the checkout.
        cmd.current_dir(&self.target)
            .args(["--no-prompt", "--message", "selected"]);
        cmd
    }

    /// Commits every change of the `ov` overlay by naming it.
    fn commit_overlay_command(&self) -> Command {
        let mut cmd = self.commit_command();
        cmd.arg("ov");
        cmd
    }

    fn inferred_commit_command(&self) -> Command {
        let mut cmd = self.command("commit");
        cmd.current_dir(&self.target)
            .args(["--no-prompt", "--message", "selected"]);
        cmd
    }
}

fn commit_index(repo: &git2::Repository) {
    let tree = repo
        .find_tree(repo.index().unwrap().write_tree().unwrap())
        .unwrap();
    let parent = repo.head().ok().map(|head| head.peel_to_commit().unwrap());
    let parents: Vec<_> = parent.iter().collect();
    let signature = repo.signature().unwrap();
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

fn install_hook(fixture: &Fixture, name: &str, body: &str) {
    let path = fixture.source.join(".git/hooks").join(name);
    fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn naming_an_overlay_commits_all_current_owned_changes() {
    let fixture = Fixture::with_paths(&["other", "deleted"]);
    fixture.apply();
    fs::write(fixture.target.join("file"), "staged").unwrap();
    fixture.add();
    fs::write(fixture.target.join("file"), "current").unwrap();
    fs::write(fixture.target.join("other"), "unstaged").unwrap();
    fs::remove_file(fixture.target.join("deleted")).unwrap();
    let repo = git2::Repository::open(&fixture.source).unwrap();
    let mut index = repo.index().unwrap();
    let sibling = index.get_path(Path::new("sibling"), 0).unwrap();
    index
        .add_frombuffer(&sibling, b"unrelated staging")
        .unwrap();
    index.write().unwrap();
    fixture.commit_overlay_command().assert().success();
    let tree = repo.head().unwrap().peel_to_tree().unwrap();
    for (path, expected) in [
        ("ov/file", b"current".as_slice()),
        ("ov/other", b"unstaged"),
    ] {
        assert_eq!(
            repo.find_blob(tree.get_path(Path::new(path)).unwrap().id())
                .unwrap()
                .content(),
            expected
        );
    }
    assert!(tree.get_path(Path::new("ov/deleted")).is_err());
    assert_eq!(
        repo.find_blob(tree.get_path(Path::new("sibling")).unwrap().id())
            .unwrap()
            .content(),
        b"sibling original"
    );
    index.read(true).unwrap();
    assert_eq!(
        repo.find_blob(index.get_path(Path::new("sibling"), 0).unwrap().id)
            .unwrap()
            .content(),
        b"unrelated staging"
    );
}

#[test]
fn a_matching_overlay_name_takes_precedence_over_a_path_but_dot_slash_selects_the_path() {
    let fixture = Fixture::with_paths(&["ov", "other"]);
    fixture.apply();
    fs::write(fixture.target.join("ov"), "path edit").unwrap();
    fs::write(fixture.target.join("other"), "other edit").unwrap();
    fixture
        .command("commit")
        .current_dir(&fixture.target)
        .args(["./ov", "--no-prompt"])
        .assert()
        .success();
    let repo = git2::Repository::open(&fixture.source).unwrap();
    let tree = repo.head().unwrap().peel_to_tree().unwrap();
    assert_eq!(
        repo.find_blob(tree.get_path(Path::new("ov/other")).unwrap().id())
            .unwrap()
            .content(),
        b"original"
    );
    fixture
        .command("commit")
        .current_dir(&fixture.target)
        .args(["ov", "--no-prompt"])
        .assert()
        .success();
    let tree = repo.head().unwrap().peel_to_tree().unwrap();
    assert_eq!(
        repo.find_blob(tree.get_path(Path::new("ov/other")).unwrap().id())
            .unwrap()
            .content(),
        b"other edit"
    );
}

#[rstest]
#[case("a\\b", "a/b")]
#[case("a/b", "a\\b")]
fn prepared_commits_keep_literal_backslashes_independent_of_nested_paths(
    #[case] selected: &str,
    #[case] unselected: &str,
) {
    let fixture = Fixture::with_paths(&[selected, unselected]);
    fixture.apply();
    let repo = git2::Repository::open(&fixture.source).unwrap();
    let other = PathBuf::from("ov").join(unselected);
    let selected_path = PathBuf::from("ov").join(selected);
    let mut index = repo.index().unwrap();
    let entry = index.get_path(&other, 0).unwrap();
    index
        .add_frombuffer(&entry, b"independently staged")
        .unwrap();
    index.write().unwrap();
    fs::write(fixture.target.join(selected), "selected change").unwrap();
    fs::write(fixture.target.join(unselected), "unselected target").unwrap();
    // An explicit operand prepares ordinary content directly, without over add.
    fixture.commit_command().arg(selected).assert().success();
    let tree = repo.head().unwrap().peel_to_tree().unwrap();
    let blob = |path: &Path| {
        repo.find_blob(tree.get_path(path).unwrap().id())
            .unwrap()
            .content()
            .to_vec()
    };
    assert_eq!(blob(&selected_path), b"selected change");
    assert_eq!(blob(&other), b"original");
    index.read(true).unwrap();
    assert_eq!(
        repo.find_blob(index.get_path(&other, 0).unwrap().id)
            .unwrap()
            .content(),
        b"independently staged"
    );
    assert_eq!(
        repo.find_blob(index.get_path(&selected_path, 0).unwrap().id)
            .unwrap()
            .content(),
        b"selected change"
    );
    assert_eq!(fs::read(fixture.source.join(other)).unwrap(), b"original");
    assert_eq!(
        fs::read(fixture.target.join(unselected)).unwrap(),
        b"unselected target"
    );
}

#[test]
fn a_git_failure_after_publication_does_not_restore_old_checkout_sources() {
    let fixture = Fixture::new();
    fixture.apply();
    fs::write(fixture.target.join("file"), b"committed source update").unwrap();
    fixture.add();
    install_hook(
        &fixture,
        "reference-transaction",
        "if [ \"$1\" = committed ]; then kill -KILL \"$PPID\"; fi",
    );
    fixture.commit_overlay_command().assert().success();
    assert_eq!(
        fs::read(fixture.source.join("ov/file")).unwrap(),
        b"committed source update"
    );
    let repo = git2::Repository::open(&fixture.source).unwrap();
    let entry = repo
        .head()
        .unwrap()
        .peel_to_tree()
        .unwrap()
        .get_path(Path::new("ov/file"))
        .unwrap();
    assert_eq!(
        repo.find_blob(entry.id()).unwrap().content(),
        b"committed source update"
    );
    assert_eq!(
        repo.index()
            .unwrap()
            .get_path(Path::new("ov/file"), 0)
            .unwrap()
            .id,
        entry.id()
    );
}

#[test]
fn selected_commits_tolerate_real_index_cache_refreshes() {
    let fixture = Fixture::new();
    fixture.apply();
    fs::write(fixture.target.join("file"), b"selected change").unwrap();
    fixture.add();
    let index = fixture.source.join(".git/index");
    let before = fs::read(&index).unwrap();
    // Changing the encoding forces a real-index rewrite without touching the
    // source files, including the fixture's deliberately unpopulated gitlink.
    install_hook(
        &fixture,
        "pre-commit",
        "GIT_INDEX_FILE=\"$(git rev-parse --absolute-git-dir)/index\" git update-index --index-version 4",
    );
    fixture.inferred_commit_command().assert().success();
    assert_ne!(fs::read(index).unwrap(), before);
    let repo = git2::Repository::open(&fixture.source).unwrap();
    let tree = repo.head().unwrap().peel_to_tree().unwrap();
    let entry = tree.get_path(Path::new("ov/file")).unwrap();
    assert_eq!(
        repo.find_blob(entry.id()).unwrap().content(),
        b"selected change"
    );
}

#[test]
fn a_hooks_executable_bit_edit_is_preserved_and_blocks_checkout_publication() {
    let fixture = Fixture::new();
    fixture.apply();
    fs::write(fixture.target.join("file"), b"staged change").unwrap();
    fixture.add();
    let repo = git2::Repository::open(&fixture.source).unwrap();
    let head = repo.head().unwrap().target();
    install_hook(&fixture, "pre-commit", "chmod +x ov/file");
    fixture
        .commit_overlay_command()
        .assert()
        .failure()
        .stderr(contains("changed during commit hooks"));
    assert_eq!(repo.head().unwrap().target(), head);
    assert_eq!(
        fs::read(fixture.source.join("ov/file")).unwrap(),
        b"original"
    );
    assert_ne!(
        fs::metadata(fixture.source.join("ov/file"))
            .unwrap()
            .permissions()
            .mode()
            & 0o111,
        0
    );
}

#[test]
fn unrelated_root_attributes_deletion_stays_staged_outside_selected_commits() {
    let fixture = Fixture::new();
    let recipient = age::x25519::Identity::generate().to_public().to_string();
    fixture
        .command("user")
        .args(["add", "alice", "--recipient", &recipient])
        .assert()
        .success();
    fs::write(fixture.source.join(".gitattributes"), "*.txt text\n").unwrap();
    let repo = git2::Repository::open(&fixture.source).unwrap();
    let mut index = repo.index().unwrap();
    index.add_path(Path::new(".gitattributes")).unwrap();
    index.write().unwrap();
    commit_index(&repo);
    fixture.apply();
    fs::write(fixture.target.join("file"), b"selected change").unwrap();
    fixture.add();
    fs::remove_file(fixture.source.join(".gitattributes")).unwrap();
    let mut index = repo.index().unwrap();
    // over add updated the index in another process; retain that staged file
    // rather than overwriting it through this fixture's cached libgit2 handle.
    index.read(true).unwrap();
    index.remove_path(Path::new(".gitattributes")).unwrap();
    index.write().unwrap();
    let head = repo.head().unwrap().target();
    fixture
        .commit_overlay_command()
        .assert()
        .failure()
        .stderr(contains(".gitattributes deletion"));
    assert_eq!(repo.head().unwrap().target(), head);
    assert!(
        repo.index()
            .unwrap()
            .get_path(Path::new(".gitattributes"), 0)
            .is_none()
    );
    assert!(!fixture.source.join(".gitattributes").exists());
}

#[rstest]
#[case("outside", "--message")]
#[case("source", "-m")]
#[case("target", "--message")]
#[case("nested_source", "-m")]
#[case("nested_target", "-m")]
fn path_operands_commit_current_contents_and_preserve_other_changes(
    #[case] context: &str,
    #[case] message_flag: &str,
) {
    let fixture = Fixture::new();
    fs::create_dir(fixture.source.join("ov/nested")).unwrap();
    fs::write(fixture.source.join("ov/nested/second"), "second original").unwrap();
    let repo = git2::Repository::open(&fixture.source).unwrap();
    let mut index = repo.index().unwrap();
    index.add_path(Path::new("ov/nested/second")).unwrap();
    index.write().unwrap();
    commit_index(&repo);
    fixture.apply();
    fs::write(fixture.target.join("file"), "first staged").unwrap();
    fs::write(fixture.target.join("nested/second"), "second staged").unwrap();
    fixture.add();
    fs::write(fixture.target.join("nested/second"), "second unstaged").unwrap();

    let (cwd, operand) = match context {
        "source" => (fixture.source.join("ov"), "nested/second"),
        "target" => (fixture.target.clone(), "nested/second"),
        "nested_source" => (fixture.source.join("ov/nested"), "second"),
        "nested_target" => (fixture.target.join("nested"), "second"),
        _ => (fixture.temp.path().to_path_buf(), "nested/second"),
    };
    // From an unrelated directory a relative operand names nothing, so it must be absolute.
    let operand = if context == "outside" {
        fixture.target.join(operand)
    } else {
        PathBuf::from(operand)
    };
    let mut command = fixture.command("commit");
    command.current_dir(cwd);
    command
        .args([message_flag, "focused"])
        .arg(operand)
        .assert()
        .success();
    let head = repo.head().unwrap().peel_to_tree().unwrap();
    let blob = |path: &str| {
        repo.find_blob(head.get_path(Path::new(path)).unwrap().id())
            .unwrap()
            .content()
            .to_vec()
    };
    assert_eq!(blob("ov/file"), b"original");
    assert_eq!(blob("ov/nested/second"), b"second unstaged");
    assert_eq!(
        fs::read(fixture.target.join("nested/second")).unwrap(),
        b"second unstaged"
    );
    let index = common::staged_index(&repo);
    assert_ne!(
        index.get_path(Path::new("ov/file"), 0).unwrap().id,
        head.get_path(Path::new("ov/file")).unwrap().id()
    );
    // Advancing the whole-unit checkpoint must still allow a second focused commit.
    fixture.commit_command().arg("file").assert().success();
    assert_eq!(
        fs::read(fixture.source.join("ov/file")).unwrap(),
        b"first staged"
    );
}

#[rstest]
#[case(false)]
#[case(true)]
fn an_absolute_operand_commits_unstaged_contents_from_an_unrelated_directory(
    #[case] source_operand: bool,
) {
    let fixture = Fixture::new();
    fixture.apply();
    fs::write(fixture.target.join("file"), "current contents").unwrap();
    let mut command = fixture.command("commit");
    command.current_dir(fixture.temp.path());
    command
        .args(["--no-prompt"])
        .arg(if source_operand {
            fixture.source.join("ov/file")
        } else {
            fixture.target.join("file")
        })
        .assert()
        .success();
    assert_eq!(
        fs::read(fixture.source.join("ov/file")).unwrap(),
        b"current contents"
    );
    assert_eq!(
        fs::read(fixture.target.join("file")).unwrap(),
        b"current contents"
    );
    let repo = git2::Repository::open(&fixture.source).unwrap();
    let tree = repo.head().unwrap().peel_to_tree().unwrap();
    let blob = repo
        .find_blob(tree.get_path(Path::new("ov/file")).unwrap().id())
        .unwrap();
    assert_eq!(blob.content(), b"current contents");
    fixture
        .command("sync")
        .args(["ov", "--no-prompt", "--target"])
        .arg(&fixture.home)
        .assert()
        .success();
}

#[test]
fn a_pathless_commit_preserves_edits_made_after_staging() {
    let fixture = Fixture::new();
    fixture.apply();
    fs::write(fixture.target.join("file"), "staged").unwrap();
    fixture.add();
    fs::write(fixture.target.join("file"), "later edit").unwrap();
    fixture
        .command("commit")
        .current_dir(&fixture.target)
        .args(["--no-prompt"])
        .assert()
        .success();
    assert_eq!(fs::read(fixture.source.join("ov/file")).unwrap(), b"staged");
    assert_eq!(
        fs::read(fixture.target.join("file")).unwrap(),
        b"later edit"
    );
}

#[test]
fn inferred_relative_operands_do_not_commit_colliding_source_relative_files() {
    let fixture = Fixture::new();
    fs::create_dir_all(fixture.source.join("ov/home/checkout")).unwrap();
    fs::write(
        fixture.source.join("ov/home/checkout/file"),
        "collision original",
    )
    .unwrap();
    let repo = git2::Repository::open(&fixture.source).unwrap();
    let mut index = repo.index().unwrap();
    index.add_path(Path::new("ov/home/checkout/file")).unwrap();
    index.write().unwrap();
    commit_index(&repo);
    fixture.apply();
    fs::write(fixture.target.join("file"), "intended edit").unwrap();
    fs::write(
        fixture.target.join("home/checkout/file"),
        "unselected collision",
    )
    .unwrap();
    fixture
        .command("commit")
        .current_dir(fixture.temp.path())
        .args(["--no-prompt"])
        .arg("home/checkout/file")
        .assert()
        .success();
    let tree = repo.head().unwrap().peel_to_tree().unwrap();
    let blob = |path: &str| {
        repo.find_blob(tree.get_path(Path::new(path)).unwrap().id())
            .unwrap()
            .content()
            .to_vec()
    };
    assert_eq!(blob("ov/file"), b"intended edit");
    assert_eq!(blob("ov/home/checkout/file"), b"collision original");
    assert_eq!(
        fs::read(fixture.target.join("home/checkout/file")).unwrap(),
        b"unselected collision"
    );
}

#[test]
fn an_operand_owned_by_another_collection_is_not_attributed_to_a_same_named_overlay() {
    let applied = Fixture::new();
    applied.apply();
    let other = Fixture::new();
    let repo = git2::Repository::open(&other.source).unwrap();
    let head = repo.head().unwrap().target();
    other
        .command("commit")
        .env("XDG_STATE_HOME", applied.temp.path().join("state"))
        .current_dir(other.temp.path())
        .args(["--no-prompt"])
        .arg(applied.target.join("file"))
        .assert()
        .failure()
        .stderr(contains("is not owned by any overlay"));
    assert_eq!(repo.head().unwrap().target(), head);
}

#[rstest]
#[case(false)]
#[case(true)]
fn aliased_operands_infer_recorded_checkout_ownership(#[case] source_operand: bool) {
    let fixture = Fixture::new();
    fixture.apply();
    fs::write(fixture.target.join("file"), "aliased edit").unwrap();
    let alias = fixture.temp.path().join("alias");
    symlink(
        if source_operand {
            fixture.source.join("ov")
        } else {
            fixture.target.clone()
        },
        &alias,
    )
    .unwrap();
    fixture
        .command("commit")
        .current_dir(fixture.temp.path())
        .args(["--no-prompt"])
        .arg(alias.join("file"))
        .assert()
        .success();
    assert_eq!(
        fs::read(fixture.source.join("ov/file")).unwrap(),
        b"aliased edit"
    );
}

#[test]
fn a_selected_file_reverted_to_head_does_not_commit_its_obsolete_staging() {
    let fixture = Fixture::new();
    fixture.apply();
    fs::write(fixture.target.join("file"), "stale staging").unwrap();
    fixture.add();
    fs::write(fixture.target.join("file"), "original").unwrap();
    let repo = git2::Repository::open(&fixture.source).unwrap();
    let head = repo.head().unwrap().target();
    fixture
        .commit_command()
        .arg("file")
        .assert()
        .success()
        .stdout(contains("nothing to commit"));
    assert_eq!(repo.head().unwrap().target(), head);
}

#[test]
fn a_failed_hook_does_not_stage_explicit_checkout_contents() {
    let fixture = Fixture::new();
    fixture.apply();
    fs::write(fixture.target.join("file"), "unstaged edit").unwrap();
    let repo = git2::Repository::open(&fixture.source).unwrap();
    let hook = repo.path().join("hooks/pre-commit");
    fs::write(&hook, "#!/bin/sh\nexit 1\n").unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    let head = repo.head().unwrap().target();
    let index = fs::read(repo.path().join("index")).unwrap();
    fixture.commit_command().arg("file").assert().failure();
    assert_eq!(repo.head().unwrap().target(), head);
    assert_eq!(fs::read(repo.path().join("index")).unwrap(), index);
    assert_eq!(
        fs::read(fixture.source.join("ov/file")).unwrap(),
        b"original"
    );
    assert_eq!(
        fs::read(fixture.target.join("file")).unwrap(),
        b"unstaged edit"
    );
}

#[test]
fn a_hook_editing_the_selected_target_requires_a_retry_without_staging() {
    let fixture = Fixture::new();
    fixture.apply();
    fs::write(fixture.target.join("file"), "unstaged edit").unwrap();
    let repo = git2::Repository::open(&fixture.source).unwrap();
    let hook = repo.path().join("hooks/pre-commit");
    fs::write(
        &hook,
        format!(
            "#!/bin/sh\nprintf 'hook edit' > '{}'\n",
            fixture.target.join("file").display()
        ),
    )
    .unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    let head = repo.head().unwrap().target();
    let index = fs::read(repo.path().join("index")).unwrap();
    fixture
        .commit_command()
        .arg("file")
        .assert()
        .failure()
        .stderr(contains("changed while preparing"));
    assert_eq!(repo.head().unwrap().target(), head);
    assert_eq!(fs::read(repo.path().join("index")).unwrap(), index);
    assert_eq!(fs::read(fixture.target.join("file")).unwrap(), b"hook edit");
}

#[rstest]
#[case(false, false)]
#[case(true, false)]
#[case(false, true)]
fn commit_inference_uses_the_same_namespace_for_aliased_collections_and_cwd(
    #[case] target_context: bool,
    #[case] remove_association: bool,
) {
    let fixture = Fixture::new();
    fixture.apply();
    let alias = fixture.temp.path().join("source-alias");
    symlink(&fixture.source, &alias).unwrap();
    if remove_association {
        // Descriptor-based source inference must also work before a checkout is associated.
        fs::remove_file(fixture.temp.path().join("state/over/virtual_checkout.toml")).unwrap();
    }
    Command::cargo_bin("over")
        .unwrap()
        .env("XDG_STATE_HOME", fixture.temp.path().join("state"))
        .current_dir(if target_context {
            fixture.target.clone()
        } else {
            fixture.source.join("ov")
        })
        .arg("--home")
        .arg(alias)
        .args(["commit", "--no-prompt"])
        .assert()
        .success()
        .stdout(contains("nothing to commit"));
}

#[test]
fn commit_ignores_unrelated_overlays_and_untracked_repository_trees() {
    let fixture = Fixture::new();
    fixture.apply();
    fs::write(fixture.target.join("file"), "staged").unwrap();
    fixture.add();
    fs::write(fixture.source.join("over.yaml"), "host_overlay: host\n").unwrap();
    fs::create_dir(fixture.source.join("host")).unwrap();
    // Default metadata may be necessary, but its schema warnings are not this overlay's warnings.
    fs::write(
        fixture.source.join("host/over.yaml"),
        "unrelated_key: true\n",
    )
    .unwrap();
    for index in 0..100 {
        let unrelated = fixture.source.join(format!("unrelated-{index}"));
        fs::create_dir(&unrelated).unwrap();
        fs::write(unrelated.join("over.yaml"), "[invalid YAML").unwrap();
        for root in [fixture.source.join("ov"), fixture.target.clone()] {
            let untracked = root.join(format!("untracked-{index}"));
            fs::create_dir(&untracked).unwrap();
            // An eager ignore/diagnostic walk would parse these invalid rule bytes.
            fs::write(untracked.join(".overignore"), [0xff]).unwrap();
            fs::write(untracked.join("secret.age"), "unrelated encrypted data").unwrap();
        }
    }
    fixture
        .command("commit")
        .current_dir(&fixture.target)
        .args(["-m", "focused", "file"])
        .assert()
        .success()
        .stderr(contains("WARN").not().and(contains("unrelated-").not()));
}

#[test]
fn a_missing_directory_operand_commits_unstaged_deletions_without_walking_it() {
    let fixture = Fixture::new();
    fs::create_dir(fixture.source.join("ov/deleted")).unwrap();
    fs::write(fixture.source.join("ov/deleted/file"), "delete me").unwrap();
    let repo = git2::Repository::open(&fixture.source).unwrap();
    let mut index = repo.index().unwrap();
    index.add_path(Path::new("ov/deleted/file")).unwrap();
    index.write().unwrap();
    commit_index(&repo);
    fixture.apply();
    fs::remove_dir_all(fixture.target.join("deleted")).unwrap();
    fixture
        .commit_command()
        .args(["deleted", "deleted/file"])
        .assert()
        .success();
    assert!(
        repo.head()
            .unwrap()
            .peel_to_tree()
            .unwrap()
            .get_path(Path::new("ov/deleted/file"))
            .is_err()
    );
}

#[rstest]
#[case(false)]
#[case(true)]
fn unselected_unsupported_changes_or_index_conflicts_do_not_block_selected_paths(
    #[case] conflict: bool,
) {
    let fixture = Fixture::new();
    fixture.apply();
    fs::write(fixture.target.join("file"), "selected").unwrap();
    fixture.add();
    let repo = git2::Repository::open(&fixture.source).unwrap();
    let mut index = repo.index().unwrap();
    let mut other = index.get_path(Path::new("ov/link"), 0).unwrap();
    other.id = repo.blob(b"unrelated symlink target").unwrap();
    if conflict {
        index.remove_path(Path::new("ov/link")).unwrap();
        for stage in 1..=3 {
            other.flags = (other.flags & !0x3000) | (stage << 12);
            index.add(&other).unwrap();
        }
    } else {
        index.add(&other).unwrap();
    }
    index.write().unwrap();
    let before = entries_beside_the_committed_file(&repo);
    fixture.commit_command().arg("file").assert().success();
    assert_eq!(entries_beside_the_committed_file(&repo), before);
    assert_eq!(
        fs::read(fixture.source.join("ov/file")).unwrap(),
        b"selected"
    );
    assert_eq!(
        fs::read_link(fixture.source.join("ov/link")).unwrap(),
        Path::new("file")
    );
}

#[test]
fn a_partial_commit_cannot_hide_unselected_source_advancement_in_its_checkpoint() {
    let fixture = Fixture::new();
    fixture.apply();
    let repo = git2::Repository::open(&fixture.source).unwrap();
    fs::write(fixture.source.join("ov/advanced"), "source advanced").unwrap();
    let mut index = repo.index().unwrap();
    index.add_path(Path::new("ov/advanced")).unwrap();
    index.write().unwrap();
    commit_index(&repo);
    fs::write(fixture.target.join("file"), "selected").unwrap();
    // External Git can stage despite over add's source-advancement guard.
    let selected = index.get_path(Path::new("ov/file"), 0).unwrap();
    index.add_frombuffer(&selected, b"selected").unwrap();
    index.write().unwrap();
    let head = repo.head().unwrap().target();
    let before = fs::read(repo.path().join("index")).unwrap();
    fixture
        .commit_command()
        .arg("file")
        .assert()
        .failure()
        .stderr(contains("sync before committing"));
    assert_eq!(repo.head().unwrap().target(), head);
    assert_eq!(fs::read(repo.path().join("index")).unwrap(), before);
}

#[cfg(unix)]
#[rstest::rstest]
#[case("focusex\u{7f}d\r", Some("focused\n"))]
#[case("\r", Some("over commit: 1 file changed\n"))]
#[case("\u{1b}", None)]
fn interactive_message_input_starts_below_the_question_and_records_edited_text(
    #[case] answer: &str,
    #[case] expected: Option<&str>,
) {
    let mut fixture = Fixture::new();
    // Exercise wrapped headings on Linux too, rather than relying on macOS's longer temporary paths.
    fixture.home = fixture.temp.path().join("destination-with-a-long-name-that-forces-the-commit-message-question-to-wrap-across-terminal-rows");
    fixture.target = fixture.home.join("checkout");
    fixture.apply();
    fs::write(fixture.target.join("file"), "selected").unwrap();
    fixture.add();
    let repo = git2::Repository::open(&fixture.source).unwrap();
    let head = repo.head().unwrap().target();
    let index = fs::read(repo.path().join("index")).unwrap();
    // Raw, prompt-synchronized input exercises choisir's editor rather than the PTY's canonical line discipline.
    let output = Command::new("python3")
        .args(["-c", include_str!("fixtures/age-pty.py")])
        .arg(serde_json::to_string(&[("Commit message", answer)]).unwrap())
        .arg(assert_cmd::cargo::cargo_bin!("over"))
        .arg("--home")
        .arg(&fixture.source)
        .args(["commit", "file"])
        // Relative operands name checkout files, so run from the checkout.
        .current_dir(&fixture.target)
        .env("XDG_STATE_HOME", fixture.temp.path().join("state"))
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", fixture.temp.path().join("gitconfig"))
        .env("OVER_TEST_PTY_RAW_INPUT", "1")
        .env("OVER_TEST_PTY_SPLIT_STDOUT", "1")
        .env("NO_COLOR", "1")
        .env("TERM", "xterm")
        .timeout(std::time::Duration::from_secs(25))
        .output()
        .unwrap();
    let transcript = String::from_utf8_lossy(&output.stderr);
    let transcript = console::strip_ansi_codes(&transcript);
    assert_ne!(output.status.code(), Some(124), "{transcript}");
    assert_ne!(output.status.code(), Some(125), "{transcript}");
    assert_eq!(output.status.success(), expected.is_some(), "{transcript}");
    assert!(
        transcript
            .replace(['\n', '\r'], "")
            .contains(&fixture.target.join("file").display().to_string()),
        "{transcript}"
    );
    assert!(!transcript.contains("Backspace/Delete"), "{transcript}");
    assert!(!transcript.contains("Enter accept"), "{transcript}");
    let question = transcript.split_once("Commit message").unwrap().1;
    let rows: Vec<_> = question.lines().collect();
    let editor = rows
        .iter()
        .position(|row| row.trim_start_matches(['\r', ' ']).starts_with("› "))
        .expect("the message editor has its own row");
    assert!(editor > 0, "{transcript}");
    // Every wrapped heading row must precede the editor, without an inline editor marker or entered text.
    assert!(
        rows[..editor]
            .iter()
            .all(|row| !row.contains('›') && !row.contains("focused")),
        "{transcript}"
    );
    if let Some(message) = expected {
        assert_eq!(
            repo.head().unwrap().peel_to_commit().unwrap().message(),
            Ok(message)
        );
    } else {
        assert_eq!(repo.head().unwrap().target(), head);
        assert_eq!(fs::read(repo.path().join("index")).unwrap(), index);
    }
}

#[test]
fn commit_prompt_lists_only_selected_current_and_staged_checkout_files() {
    let fixture = Fixture::with_paths(&["other", "excluded", "reverted"]);
    fixture.apply();
    for path in ["file", "excluded", "reverted"] {
        fs::write(fixture.target.join(path), "staged").unwrap();
    }
    fixture.add();
    fs::write(fixture.target.join("file"), "current").unwrap();
    fs::write(fixture.target.join("other"), "current").unwrap();
    fs::write(fixture.target.join("reverted"), "original").unwrap();
    let output = Command::new("python3")
        .args(["-c", include_str!("fixtures/age-pty.py")])
        .arg(serde_json::to_string(&[("Commit message", "\u{1b}")]).unwrap())
        .arg(assert_cmd::cargo::cargo_bin!("over"))
        .arg("--home")
        .arg(&fixture.source)
        .args(["commit", "file", "other", "reverted"])
        // Relative operands name checkout files, so run from the checkout.
        .current_dir(&fixture.target)
        .env("XDG_STATE_HOME", fixture.temp.path().join("state"))
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", fixture.temp.path().join("gitconfig"))
        .env("OVER_TEST_PTY_RAW_INPUT", "1")
        .env("OVER_TEST_PTY_SPLIT_STDOUT", "1")
        .env("NO_COLOR", "1")
        .env("TERM", "xterm")
        .timeout(std::time::Duration::from_secs(25))
        .output()
        .unwrap();
    let output_text = String::from_utf8_lossy(&output.stderr);
    let transcript = console::strip_ansi_codes(&output_text);
    let transcript = transcript.replace(['\n', '\r'], "");
    assert!(
        transcript.contains("Changes to be committed:"),
        "{transcript}"
    );
    assert!(transcript.contains("ov:"), "{transcript}");
    for path in ["file", "other"] {
        assert_eq!(
            transcript
                .matches(&fixture.target.join(path).display().to_string())
                .count(),
            1,
            "{transcript}"
        );
        assert!(
            transcript.contains(&format!(
                "M {} (unstaged)",
                fixture.target.join(path).display()
            )),
            "{transcript}"
        );
    }
    for path in ["excluded", "reverted"] {
        assert!(
            !transcript.contains(&fixture.target.join(path).display().to_string()),
            "{transcript}"
        );
    }
}

#[test]
fn intent_to_add_preserves_unstaged_content_and_does_not_publish_empty_files() {
    let fixture = Fixture::new();
    fixture.apply();
    let repo = git2::Repository::open(&fixture.source).unwrap();
    fs::write(fixture.source.join("ov/new"), "").unwrap();
    assert!(
        std::process::Command::new("git")
            .current_dir(&fixture.source)
            .args(["add", "-N", "ov/new"])
            .status()
            .unwrap()
            .success()
    );
    fs::write(fixture.target.join("new"), "unstaged target\n").unwrap();
    let head = repo.head().unwrap().target().unwrap();
    let index = fs::read(repo.path().join("index")).unwrap();
    let state_path = fixture.temp.path().join("state/over/virtual_checkout.toml");
    let state = fs::read(&state_path).unwrap();
    fixture
        .command("status")
        .args(["ov", "--verbose", "--target"])
        .arg(&fixture.home)
        .assert()
        .success()
        .stdout(contains("unstaged"));
    fixture
        .inferred_commit_command()
        .assert()
        .success()
        .stdout(contains("nothing to commit"));
    assert_eq!(repo.head().unwrap().target(), Some(head));
    assert_eq!(fs::read(repo.path().join("index")).unwrap(), index);
    assert_eq!(fs::read(&state_path).unwrap(), state);

    // An independent staged edit may commit without consuming the reserved path.
    fs::write(fixture.target.join("file"), "selected").unwrap();
    fixture
        .command("add")
        .args(["--overlay", "ov", "--target"])
        .arg(&fixture.home)
        .arg(fixture.target.join("file"))
        .assert()
        .success();
    fixture.inferred_commit_command().assert().success();
    let tree = repo.head().unwrap().peel_to_tree().unwrap();
    assert!(tree.get_path(Path::new("ov/new")).is_err());
    assert_eq!(fs::read(fixture.source.join("ov/new")).unwrap(), b"");
    assert_eq!(
        fs::read(fixture.target.join("new")).unwrap(),
        b"unstaged target\n"
    );
    let mut index = repo.index().unwrap();
    index.read(true).unwrap();
    assert!(
        git2::IndexEntryExtendedFlag::from_bits_truncate(
            index
                .get_path(Path::new("ov/new"), 0)
                .unwrap()
                .flags_extended
        )
        .is_intent_to_add()
    );
}

#[test]
fn full_staging_status_diff_commit_sync_and_unapply_share_clean_filters_and_ignored_modes() {
    let fixture = Fixture::new();
    let repo = git2::Repository::open(&fixture.source).unwrap();
    repo.config()
        .unwrap()
        .set_bool("core.filemode", false)
        .unwrap();
    repo.config()
        .unwrap()
        .set_str("filter.upper.clean", "tr a-z A-Z")
        .unwrap();
    repo.config()
        .unwrap()
        .set_str("filter.upper.smudge", "tr A-Z a-z")
        .unwrap();
    fs::write(
        fixture.source.join(".gitattributes"),
        "ov/file text eol=crlf filter=upper\n",
    )
    .unwrap();
    fs::write(fixture.source.join("ov/file"), "original\r\n").unwrap();
    let mut index = repo.index().unwrap();
    index.add_path(Path::new(".gitattributes")).unwrap();
    let entry = index.get_path(Path::new("ov/file"), 0).unwrap();
    index.add_frombuffer(&entry, b"ORIGINAL\n").unwrap();
    index.write().unwrap();
    commit_index(&repo);
    fixture.apply();
    fs::write(fixture.target.join("file"), "original\r\n").unwrap();
    fs::set_permissions(
        fixture.source.join("ov/file"),
        fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    fs::set_permissions(
        fixture.target.join("file"),
        fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    fixture
        .command("status")
        .args(["ov", "--verbose", "--target"])
        .arg(&fixture.home)
        .assert()
        .success()
        .stdout(contains("applied"));
    fixture
        .command("diff")
        .args(["ov", "--target"])
        .arg(&fixture.home)
        .assert()
        .success()
        .stdout(contains("diff --git").not())
        // A header with no diff under it floods the output for large overlays.
        .stderr(contains("recorded base").not());
    fs::write(fixture.target.join("file"), "selected\r\n").unwrap();
    fixture
        .command("diff")
        .args(["ov", "--target"])
        .arg(&fixture.home)
        .assert()
        .success()
        // A real change must still be introduced by its header.
        .stdout(contains("diff --git"))
        .stderr(contains("recorded base"));
    let inventory = || {
        walkdir::WalkDir::new(repo.path())
            .into_iter()
            .map(|entry| entry.unwrap())
            .filter(|entry| entry.file_type().is_file())
            .map(|entry| (entry.path().to_path_buf(), fs::read(entry.path()).unwrap()))
            .collect::<std::collections::BTreeMap<_, _>>()
    };
    let before_preview = inventory();
    fixture
        .command("add")
        .args(["--overlay", "ov", "--dry-run", "--target"])
        .arg(&fixture.home)
        .arg(&fixture.target)
        .assert()
        .success();
    // Inventory the entire gitdir, not just its index: filtered previews must
    // not leave candidate blobs, synthetic trees, or locks in the source.
    assert_eq!(inventory(), before_preview);
    assert_eq!(
        fs::read(fixture.target.join("file")).unwrap(),
        b"selected\r\n"
    );
    fixture.add();
    // The CLI runs in another process; libgit2's cached index still contains
    // this fixture's original staging until explicitly refreshed.
    let index = common::staged_index(&repo);
    let indexed = index.get_path(Path::new("ov/file"), 0).unwrap();
    assert_eq!(repo.find_blob(indexed.id).unwrap().content(), b"SELECTED\n");
    assert_eq!(indexed.mode, 0o100644);
    fixture
        .command("diff")
        .args(["ov", "--target"])
        .arg(&fixture.home)
        .assert()
        .success()
        .stdout(contains("diff --git").not());
    fixture.commit_overlay_command().assert().success();
    fixture
        .command("status")
        .args(["ov", "--verbose", "--target"])
        .arg(&fixture.home)
        .assert()
        .success()
        .stdout(contains("applied"));
    let entry = repo
        .index()
        .unwrap()
        .get_path(Path::new("ov/file"), 0)
        .unwrap();
    let mut index = repo.index().unwrap();
    index.add_frombuffer(&entry, b"UPSTREAM\n").unwrap();
    index.write().unwrap();
    fs::write(fixture.source.join("ov/file"), "upstream\r\n").unwrap();
    commit_index(&repo);
    fixture
        .command("sync")
        .args(["ov", "--no-prompt", "--target"])
        .arg(&fixture.home)
        .assert()
        .success()
        .stdout(contains("fast-forwarded"));
    // Canonical equivalence must survive execution-time teardown revalidation too.
    fs::write(fixture.target.join("file"), "upstream\r\n").unwrap();
    fs::set_permissions(
        fixture.target.join("file"),
        fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    fixture
        .command("status")
        .args(["ov", "--verbose", "--target"])
        .arg(&fixture.home)
        .assert()
        .success()
        .stdout(contains("applied"));
    fixture
        .command("unapply")
        .args(["ov", "--no-prompt", "--target"])
        .arg(&fixture.home)
        .assert()
        .success();
    assert!(!fixture.target.join("file").exists());
    assert_eq!(
        fs::read(fixture.source.join("ov/file")).unwrap(),
        b"upstream\r\n"
    );
}

#[rstest]
#[case(false)]
#[case(true)]
fn committing_filtered_targets_publishes_smudged_source_bytes(#[case] explicit: bool) {
    let fixture = Fixture::new();
    let repo = configure_prefix_filter(&fixture);
    fixture.apply();
    fs::write(fixture.target.join("file"), "selected\n").unwrap();
    let mut command = fixture.commit_command();
    if explicit {
        command.arg("file");
    } else {
        fixture.add();
    }
    command.assert().success();
    assert_native_source_is_clean(&fixture);
    assert_eq!(
        fs::read(fixture.source.join("ov/file")).unwrap(),
        b"selected\n"
    );
    let tree = repo.head().unwrap().peel_to_tree().unwrap();
    assert_eq!(
        repo.find_blob(tree.get_path(Path::new("ov/file")).unwrap().id())
            .unwrap()
            .content(),
        b"clean:selected\n"
    );
}

#[test]
fn stale_checkpoints_recognize_raw_head_targets_and_sync_converges() {
    let fixture = Fixture::new();
    let repo = configure_prefix_filter(&fixture);
    fixture.apply();
    let checkpoint = fixture.temp.path().join("state/over/virtual_checkout.toml");
    let baseline = fs::read(&checkpoint).unwrap();
    let mut index = repo.index().unwrap();
    let entry = index.get_path(Path::new("ov/file"), 0).unwrap();
    index.add_frombuffer(&entry, b"clean:upstream\n").unwrap();
    index.write().unwrap();
    fs::write(fixture.source.join("ov/file"), "upstream\n").unwrap();
    commit_index(&repo);
    fixture
        .command("sync")
        .args(["ov", "--no-prompt", "--target"])
        .arg(&fixture.home)
        .assert()
        .success()
        .stdout(contains("fast-forwarded"));
    assert_eq!(
        fs::read(fixture.target.join("file")).unwrap(),
        b"clean:upstream\n"
    );
    // Recreate a checkpoint-write failure after target publication succeeded.
    fs::write(&checkpoint, baseline).unwrap();
    fixture
        .command("status")
        .args(["ov", "--verbose", "--target"])
        .arg(&fixture.home)
        .assert()
        .success()
        .stdout(contains("Fully applied"))
        .stdout(contains("✘ Conflict\n").not());
    fixture
        .command("sync")
        .args(["ov", "--no-prompt", "--target"])
        .arg(&fixture.home)
        .assert()
        .success();
    fixture
        .command("status")
        .args(["ov", "--verbose", "--target"])
        .arg(&fixture.home)
        .assert()
        .success()
        .stdout(contains("applied"));
    assert_eq!(
        fs::read(fixture.target.join("file")).unwrap(),
        b"clean:upstream\n"
    );
    assert_native_source_is_clean(&fixture);
}

#[test]
fn raw_canonical_source_bytes_are_rejected_as_native_git_unstaged_edits() {
    let fixture = Fixture::new();
    configure_prefix_filter(&fixture);
    fixture.apply();
    fs::write(fixture.target.join("file"), "selected\n").unwrap();
    fixture.add();
    // Raw blobs are valid at the target, but re-clean differently in a real worktree.
    fs::write(fixture.source.join("ov/file"), "clean:original").unwrap();
    fixture
        .commit_overlay_command()
        .assert()
        .failure()
        .stderr(contains("unstaged edits"));
    assert_eq!(
        fs::read(fixture.source.join("ov/file")).unwrap(),
        b"clean:original"
    );
}

fn configure_prefix_filter(fixture: &Fixture) -> git2::Repository {
    let repo = git2::Repository::open(&fixture.source).unwrap();
    let mut config = repo.config().unwrap();
    config
        .set_str("filter.prefix.clean", "sed 's/^/clean:/'")
        .unwrap();
    config
        .set_str("filter.prefix.smudge", "sed 's/^clean://'")
        .unwrap();
    config.set_bool("filter.prefix.required", true).unwrap();
    fs::write(
        fixture.source.join(".gitattributes"),
        "ov/file filter=prefix\n",
    )
    .unwrap();
    let mut index = repo.index().unwrap();
    index.add_path(Path::new(".gitattributes")).unwrap();
    let entry = index.get_path(Path::new("ov/file"), 0).unwrap();
    index.add_frombuffer(&entry, b"clean:original").unwrap();
    index.write().unwrap();
    commit_index(&repo);
    assert_native_source_is_clean(fixture);
    repo
}

fn assert_native_source_is_clean(fixture: &Fixture) {
    let output = std::process::Command::new("git")
        .current_dir(&fixture.source)
        .args(["diff", "--exit-code", "HEAD", "--", "ov/file"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
}

#[test]
fn full_staging_applies_non_idempotent_clean_filters_exactly_once() {
    let fixture = Fixture::new();
    let repo = git2::Repository::open(&fixture.source).unwrap();
    repo.config()
        .unwrap()
        .set_str("filter.prefix.clean", "sed 's/^/clean:/'")
        .unwrap();
    fs::write(
        fixture.source.join(".gitattributes"),
        "ov/file filter=prefix\n",
    )
    .unwrap();
    let mut index = repo.index().unwrap();
    index.add_path(Path::new(".gitattributes")).unwrap();
    let entry = index.get_path(Path::new("ov/file"), 0).unwrap();
    index.add_frombuffer(&entry, b"clean:original").unwrap();
    index.write().unwrap();
    commit_index(&repo);
    fixture.apply();
    // Materialization writes canonical blobs directly. Re-adding those exact
    // bytes must take the raw fast path rather than prepend a second prefix.
    fixture.add();
    assert_eq!(
        repo.find_blob(
            common::staged_index(&repo)
                .get_path(Path::new("ov/file"), 0)
                .unwrap()
                .id
        )
        .unwrap()
        .content(),
        b"clean:original"
    );
    fs::write(fixture.target.join("file"), "target\n").unwrap();
    for _ in 0..2 {
        fixture.add();
        let staged = common::staged_index(&repo)
            .get_path(Path::new("ov/file"), 0)
            .unwrap();
        assert_eq!(
            repo.find_blob(staged.id).unwrap().content(),
            b"clean:target\n"
        );
    }
    assert_eq!(fs::read(fixture.target.join("file")).unwrap(), b"target\n");
    assert_eq!(
        fs::read(fixture.source.join("ov/file")).unwrap(),
        b"original"
    );
}

#[test]
fn clean_symlinks_and_gitlinks_do_not_enter_checkout_views_or_regular_file_commits() {
    let fixture = Fixture::new();
    fixture.apply();
    fixture
        .command("status")
        .args(["ov", "--verbose", "--target"])
        .arg(&fixture.home)
        .assert()
        .success()
        .stdout(contains("applied"))
        .stdout(contains("module").not())
        .stdout(contains("link (unstaged)").not());
    assert!(!fixture.target.join("link").exists());
    assert!(!fixture.target.join("module").exists());
    let repo = git2::Repository::open(&fixture.source).unwrap();
    let old = repo.head().unwrap().peel_to_tree().unwrap();
    let mut index = repo.index().unwrap();
    let sibling = index.get_path(Path::new("sibling"), 0).unwrap();
    index.add_frombuffer(&sibling, b"unrelated staged").unwrap();
    let mut outside = index.get_path(Path::new("outside-link"), 0).unwrap();
    outside.id = repo.blob(b"unrelated staged destination").unwrap();
    index.add(&outside).unwrap();
    index.write().unwrap();
    let staged_sibling = repo
        .index()
        .unwrap()
        .get_path(Path::new("sibling"), 0)
        .unwrap()
        .id;
    fs::write(fixture.target.join("file"), "selected content").unwrap();
    fixture.add();

    fixture.commit_overlay_command().assert().success();

    let tree = repo.head().unwrap().peel_to_tree().unwrap();
    for path in ["ov/link", "ov/module", "sibling", "outside-link"] {
        let path = Path::new(path);
        let before = old.get_path(path).unwrap();
        let after = tree.get_path(path).unwrap();
        assert_eq!(
            (after.id(), after.filemode()),
            (before.id(), before.filemode())
        );
    }
    assert_eq!(
        repo.find_blob(tree.get_path(Path::new("ov/file")).unwrap().id())
            .unwrap()
            .content(),
        b"selected content"
    );
    assert_eq!(
        repo.index()
            .unwrap()
            .get_path(Path::new("sibling"), 0)
            .unwrap()
            .id,
        staged_sibling
    );
    assert_eq!(
        fs::read_link(fixture.source.join("ov/link")).unwrap(),
        PathBuf::from("file")
    );
    fixture
        .command("status")
        .args(["ov", "--verbose", "--target"])
        .arg(&fixture.home)
        .assert()
        .success()
        .stdout(contains("applied"))
        .stdout(contains("module").not())
        .stdout(contains("link (unstaged)").not());
}

#[test]
fn intentionally_staged_symlink_changes_are_rejected_without_committing_regular_files() {
    let fixture = Fixture::new();
    fixture.apply();
    fs::write(fixture.target.join("file"), "selected content").unwrap();
    fixture.add();
    let repo = git2::Repository::open(&fixture.source).unwrap();
    let mut index = repo.index().unwrap();
    let mut link = index.get_path(Path::new("ov/link"), 0).unwrap();
    link.id = repo.blob(b"different destination").unwrap();
    index.add(&link).unwrap();
    index.write().unwrap();
    let head = repo.head().unwrap().target().unwrap();
    let index = fs::read(repo.path().join("index")).unwrap();

    fixture
        .commit_overlay_command()
        .assert()
        .failure()
        .stderr(contains("unsupported staged checkout change"));

    assert_eq!(repo.head().unwrap().target().unwrap(), head);
    assert_eq!(fs::read(repo.path().join("index")).unwrap(), index);
    assert_eq!(
        fs::read(fixture.source.join("ov/file")).unwrap(),
        b"original"
    );
}

#[test]
fn ignored_unsupported_staged_changes_do_not_block_or_enter_selected_commits() {
    let fixture = Fixture::new();
    fs::write(fixture.source.join(".overignore"), "link\nmodule/\n").unwrap();
    fixture.apply();
    let repo = git2::Repository::open(&fixture.source).unwrap();
    let old = repo.head().unwrap().peel_to_tree().unwrap();
    let mut index = repo.index().unwrap();
    let mut link = index.get_path(Path::new("ov/link"), 0).unwrap();
    link.id = repo.blob(b"ignored staged destination").unwrap();
    index.add(&link).unwrap();
    index.remove_path(Path::new("ov/module")).unwrap();
    index.write().unwrap();
    fs::write(fixture.target.join("file"), "selected content").unwrap();
    fixture.add();
    let staged = entries_beside_the_committed_file(&repo);
    fixture.commit_overlay_command().assert().success();
    let head = repo.head().unwrap().peel_to_tree().unwrap();
    for path in ["ov/link", "ov/module"] {
        assert_eq!(
            head.get_path(Path::new(path)).unwrap().id(),
            old.get_path(Path::new(path)).unwrap().id()
        );
    }
    assert_eq!(entries_beside_the_committed_file(&repo), staged);
}

#[test]
fn failed_source_preparation_preserves_head_sources_index_targets_and_checkpoint() {
    let fixture = Fixture::new();
    fs::create_dir(fixture.source.join("ov/locked")).unwrap();
    fs::write(fixture.source.join("ov/locked/file"), "locked original").unwrap();
    let repo = git2::Repository::open(&fixture.source).unwrap();
    let mut index = repo.index().unwrap();
    index.add_path(Path::new("ov/locked/file")).unwrap();
    index.write().unwrap();
    commit_index(&repo);
    fixture.apply();
    fs::write(fixture.target.join("file"), "selected content").unwrap();
    fs::write(fixture.target.join("locked/file"), "locked staged").unwrap();
    fixture.add();
    let directory = fixture.source.join("ov/locked");
    fs::set_permissions(&directory, fs::Permissions::from_mode(0o500)).unwrap();
    // Root bypasses Unix access checks; the deterministic obstruction and ref
    // lock unit tests still exercise failure recovery under such runners.
    let probe = directory.join("probe");
    if fs::File::create(&probe).is_ok() {
        fs::remove_file(probe).unwrap();
        fs::set_permissions(directory, fs::Permissions::from_mode(0o700)).unwrap();
        return;
    }
    let head = repo.head().unwrap().target().unwrap();
    let index = fs::read(repo.path().join("index")).unwrap();
    let checkpoint = fixture.temp.path().join("state/over/virtual_checkout.toml");
    let checkpoint_before = fs::read(&checkpoint).unwrap();

    let result = fixture.commit_overlay_command().assert();
    // Restore traversal/write access before assertions so failures cannot make
    // the temporary fixture leak an unremovable directory.
    fs::set_permissions(directory, fs::Permissions::from_mode(0o700)).unwrap();
    result.failure();

    assert_eq!(repo.head().unwrap().target().unwrap(), head);
    assert_eq!(fs::read(repo.path().join("index")).unwrap(), index);
    assert_eq!(
        fs::read(fixture.source.join("ov/file")).unwrap(),
        b"original"
    );
    assert_eq!(
        fs::read(fixture.source.join("ov/locked/file")).unwrap(),
        b"locked original"
    );
    assert_eq!(
        fs::read(fixture.target.join("file")).unwrap(),
        b"selected content"
    );
    assert_eq!(
        fs::read(fixture.target.join("locked/file")).unwrap(),
        b"locked staged"
    );
    assert_eq!(fs::read(checkpoint).unwrap(), checkpoint_before);
}

fn committed(repo: &git2::Repository, path: &str) -> Option<Vec<u8>> {
    let tree = repo.head().unwrap().peel_to_tree().unwrap();
    tree.get_path(Path::new(path))
        .ok()
        .map(|entry| repo.find_blob(entry.id()).unwrap().content().to_vec())
}

#[test]
fn all_commits_modified_and_deleted_tracked_files_without_staging_them() {
    let fixture = Fixture::with_paths(&["other", "deleted", "untouched"]);
    fixture.apply();
    fs::write(fixture.target.join("file"), "edited").unwrap();
    fs::write(fixture.target.join("other"), "edited too").unwrap();
    fs::remove_file(fixture.target.join("deleted")).unwrap();
    // A file Git does not track yet needs `over add`, as with `git commit -a`.
    fs::write(fixture.target.join("fresh"), "new").unwrap();
    // The overlay is inferred from the directory, so nothing names it.
    fixture
        .inferred_commit_command()
        .arg("--all")
        .assert()
        .success();
    let repo = git2::Repository::open(&fixture.source).unwrap();
    assert_eq!(committed(&repo, "ov/file").unwrap(), b"edited");
    assert_eq!(committed(&repo, "ov/other").unwrap(), b"edited too");
    assert_eq!(committed(&repo, "ov/untouched").unwrap(), b"original");
    assert!(committed(&repo, "ov/deleted").is_none());
    assert!(committed(&repo, "ov/fresh").is_none());
}

#[test]
fn all_commits_the_current_contents_of_a_file_that_is_also_staged() {
    let fixture = Fixture::with_paths(&["other"]);
    fixture.apply();
    fs::write(fixture.target.join("file"), "staged").unwrap();
    fixture.add();
    fs::write(fixture.target.join("file"), "later edit").unwrap();
    fixture
        .inferred_commit_command()
        .arg("-a")
        .assert()
        .success();
    let repo = git2::Repository::open(&fixture.source).unwrap();
    assert_eq!(committed(&repo, "ov/file").unwrap(), b"later edit");
}

#[test]
fn all_leaves_a_path_that_was_admitted_but_not_staged_uncommitted() {
    let fixture = Fixture::new();
    fixture.apply();
    fs::write(fixture.target.join("file"), "edited").unwrap();
    // Intent-to-add reserves the path without staging content: it is not tracked yet.
    fs::write(fixture.source.join("ov/fresh"), "new").unwrap();
    fs::write(fixture.target.join("fresh"), "new").unwrap();
    let output = std::process::Command::new("git")
        .current_dir(&fixture.source)
        .env("GIT_CONFIG_GLOBAL", fixture.temp.path().join("gitconfig"))
        .args(["add", "--intent-to-add", "ov/fresh"])
        .output()
        .unwrap();
    assert!(output.status.success());
    fixture
        .inferred_commit_command()
        .arg("--all")
        .assert()
        .success();
    let repo = git2::Repository::open(&fixture.source).unwrap();
    assert_eq!(committed(&repo, "ov/file").unwrap(), b"edited");
    assert!(committed(&repo, "ov/fresh").is_none());
}

#[test]
fn all_with_a_path_commits_only_that_path() {
    let fixture = Fixture::with_paths(&["other"]);
    fixture.apply();
    fs::write(fixture.target.join("file"), "edited").unwrap();
    fs::write(fixture.target.join("other"), "left alone").unwrap();
    fixture
        .command("commit")
        .args(["--all", "--no-prompt", "--message", "one file"])
        .arg(fixture.target.join("file"))
        .assert()
        .success();
    let repo = git2::Repository::open(&fixture.source).unwrap();
    assert_eq!(committed(&repo, "ov/file").unwrap(), b"edited");
    assert_eq!(committed(&repo, "ov/other").unwrap(), b"original");
}

#[test]
fn all_with_nothing_modified_commits_nothing() {
    let fixture = Fixture::new();
    fixture.apply();
    let repo = git2::Repository::open(&fixture.source).unwrap();
    let before = repo.head().unwrap().peel_to_commit().unwrap().id();
    fixture
        .inferred_commit_command()
        .arg("--all")
        .assert()
        .success()
        .stdout(contains("nothing to commit").or(contains("Nothing to commit")));
    assert_eq!(repo.head().unwrap().peel_to_commit().unwrap().id(), before);
}

/// A deployment recorded before projections owns its whole target, and used to be walked.
fn without_projection(fixture: &Fixture) {
    let path = fixture.temp.path().join("state/over/virtual_checkout.toml");
    let mut document: toml::Value = toml::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    document["version"] = 2.into();
    let records = document["state"]["checkouts"].as_table_mut().unwrap();
    let key = records.keys().next().unwrap().clone();
    let mut record = records.remove(&key).unwrap();
    record["scope"].as_table_mut().unwrap().remove("projection");
    records.insert(key, record);
    fs::write(&path, toml::to_string(&document).unwrap()).unwrap();
}

#[rstest]
#[case::named_overlay(false)]
#[case::all(true)]
fn committing_a_deployment_without_a_projection_never_reads_a_nested_repository(#[case] all: bool) {
    let fixture = Fixture::new();
    fixture.apply();
    without_projection(&fixture);
    fs::write(fixture.target.join("file"), "edited").unwrap();
    // A clone nested in the checkout holds a file nobody may read. Reading it would fail the
    // command, or, on a real workspace, spend minutes on every file of every clone.
    let clone = fixture.target.join("clone");
    fs::create_dir_all(clone.join(".git")).unwrap();
    fs::create_dir_all(clone.join(".venv/bin")).unwrap();
    let unreadable = clone.join(".venv/bin/activate.bat");
    fs::write(&unreadable, "@echo off\r\n").unwrap();
    fs::set_permissions(&unreadable, fs::Permissions::from_mode(0o000)).unwrap();
    let mut command = if all {
        let mut command = fixture.inferred_commit_command();
        command.arg("--all");
        command
    } else {
        let mut command = fixture.command("commit");
        command.args(["ov", "--no-prompt", "--message", "selected"]);
        command
    };
    let result = command.assert();
    // Restore access first so the temporary directory can always be removed.
    fs::set_permissions(&unreadable, fs::Permissions::from_mode(0o600)).unwrap();
    result.success();
    let repo = git2::Repository::open(&fixture.source).unwrap();
    assert_eq!(committed(&repo, "ov/file").unwrap(), b"edited");
    assert!(committed(&repo, "ov/clone/.venv/bin/activate.bat").is_none());
}

/// Two checkout overlays of one source repository, applied into one home.
struct TwoOverlays {
    temp: TempDir,
    collection: PathBuf,
    home: PathBuf,
}

impl TwoOverlays {
    fn new() -> Self {
        let temp = TempDir::new().unwrap();
        let collection = temp.path().join("collection");
        let home = temp.path().join("home");
        for name in ["alpha", "beta"] {
            let source = collection.join(name);
            fs::create_dir_all(&source).unwrap();
            fs::write(source.join("file"), "original").unwrap();
            fs::write(source.join("other"), "original").unwrap();
            fs::write(
                source.join("over.yaml"),
                format!("target: ~/{name}\nmode: checkout\n"),
            )
            .unwrap();
        }
        let repo = git2::Repository::init(&collection).unwrap();
        repo.config().unwrap().set_str("user.name", "Test").unwrap();
        repo.config()
            .unwrap()
            .set_str("user.email", "test@example.com")
            .unwrap();
        let mut index = repo.index().unwrap();
        index
            .add_all(["*"], git2::IndexAddOption::DEFAULT, None)
            .unwrap();
        index.write().unwrap();
        commit_index(&repo);
        let fixture = Self {
            temp,
            collection,
            home,
        };
        for name in ["alpha", "beta"] {
            fixture
                .command("apply")
                .args([name, "--no-prompt", "--target"])
                .arg(&fixture.home)
                .assert()
                .success();
        }
        fixture
    }

    fn command(&self, command: &str) -> Command {
        let mut cmd = Command::cargo_bin("over").unwrap();
        cmd.env("XDG_STATE_HOME", self.temp.path().join("state"))
            .env("GIT_CONFIG_GLOBAL", self.temp.path().join("gitconfig"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .arg("--home")
            .arg(&self.collection)
            .arg(command);
        cmd
    }

    fn commit(&self) -> Command {
        let mut cmd = self.command("commit");
        cmd.current_dir(self.temp.path())
            .args(["--no-prompt", "--message", "multi"]);
        cmd
    }

    fn repo(&self) -> git2::Repository {
        git2::Repository::open(&self.collection).unwrap()
    }

    fn committed(&self, path: &str) -> Vec<u8> {
        let repo = self.repo();
        let tree = repo.head().unwrap().peel_to_tree().unwrap();
        let entry = tree.get_path(Path::new(path)).unwrap();
        repo.find_blob(entry.id()).unwrap().content().to_vec()
    }
}

#[test]
fn operands_from_different_overlays_are_recorded_in_one_commit() {
    let fixture = TwoOverlays::new();
    fs::write(fixture.home.join("alpha/file"), "alpha edit").unwrap();
    fs::write(fixture.home.join("alpha/other"), "alpha other edit").unwrap();
    fs::write(fixture.home.join("beta/file"), "beta edit").unwrap();
    let before = fixture.repo().head().unwrap().target().unwrap();
    fixture
        .commit()
        .arg(fixture.home.join("alpha/file"))
        .arg(fixture.home.join("beta/file"))
        .assert()
        .success();
    let repo = fixture.repo();
    let tip = repo.head().unwrap().peel_to_commit().unwrap();
    // A single commit on top of the fixture commit carries both overlays' changes.
    assert_eq!(tip.parent_count(), 1);
    assert_eq!(tip.parent_id(0).unwrap(), before);
    assert_eq!(tip.message(), Ok("multi\n"));
    assert_eq!(fixture.committed("alpha/file"), b"alpha edit");
    assert_eq!(fixture.committed("beta/file"), b"beta edit");
    // Only the named files are recorded; the other edit stays in the checkout, uncommitted.
    assert_eq!(fixture.committed("alpha/other"), b"original");
    assert_eq!(
        fs::read(fixture.home.join("alpha/other")).unwrap(),
        b"alpha other edit"
    );
}

#[test]
fn several_files_of_one_overlay_and_a_file_of_another_make_one_commit() {
    let fixture = TwoOverlays::new();
    for path in ["alpha/file", "alpha/other", "beta/file"] {
        fs::write(fixture.home.join(path), "edited").unwrap();
    }
    let before = fixture.repo().head().unwrap().target().unwrap();
    fixture
        .commit()
        .arg(fixture.home.join("alpha/file"))
        .arg(fixture.home.join("beta/file"))
        .arg(fixture.home.join("alpha/other"))
        .assert()
        .success();
    let repo = fixture.repo();
    let tip = repo.head().unwrap().peel_to_commit().unwrap();
    assert_eq!(tip.parent_id(0).unwrap(), before);
    for path in ["alpha/file", "alpha/other", "beta/file"] {
        assert_eq!(fixture.committed(path), b"edited", "{path}");
    }
}

#[test]
fn a_committed_selection_leaves_the_checkouts_in_sync_for_a_later_commit() {
    let fixture = TwoOverlays::new();
    fs::write(fixture.home.join("alpha/file"), "first").unwrap();
    fs::write(fixture.home.join("beta/file"), "first").unwrap();
    fixture
        .commit()
        .arg(fixture.home.join("alpha/file"))
        .arg(fixture.home.join("beta/file"))
        .assert()
        .success();
    // Both checkouts advanced to the new commit, so a follow-up commit is not "behind its source".
    fs::write(fixture.home.join("beta/file"), "second").unwrap();
    fixture
        .commit()
        .arg(fixture.home.join("beta/file"))
        .assert()
        .success();
    assert_eq!(fixture.committed("beta/file"), b"second");
    assert_eq!(fixture.committed("alpha/file"), b"first");
}

#[test]
fn an_operand_no_overlay_owns_is_refused_before_anything_is_committed() {
    let fixture = TwoOverlays::new();
    fs::write(fixture.home.join("alpha/file"), "alpha edit").unwrap();
    fs::write(fixture.home.join("beta/file"), "beta edit").unwrap();
    fs::write(fixture.home.join("stray"), "stray").unwrap();
    let before = fixture.repo().head().unwrap().target();
    fixture
        .commit()
        .arg(fixture.home.join("alpha/file"))
        .arg(fixture.home.join("beta/file"))
        .arg(fixture.home.join("stray"))
        .assert()
        .failure()
        .stderr(contains("stray").and(contains("is not owned by any overlay")));
    assert_eq!(fixture.repo().head().unwrap().target(), before);
}

#[test]
fn two_overlay_names_commit_both_overlays_changes_in_one_commit() {
    let fixture = TwoOverlays::new();
    for path in ["alpha/file", "alpha/other", "beta/file"] {
        fs::write(fixture.home.join(path), "edited").unwrap();
    }
    let before = fixture.repo().head().unwrap().target().unwrap();
    fixture.commit().args(["alpha", "beta"]).assert().success();
    let repo = fixture.repo();
    let tip = repo.head().unwrap().peel_to_commit().unwrap();
    // Both overlays live in one collection repository, so one commit carries every change.
    assert_eq!(tip.parent_count(), 1);
    assert_eq!(tip.parent_id(0).unwrap(), before);
    for path in ["alpha/file", "alpha/other", "beta/file"] {
        assert_eq!(fixture.committed(path), b"edited", "{path}");
    }
}

#[test]
fn an_overlay_name_and_a_path_of_another_overlay_are_committed_together() {
    let fixture = TwoOverlays::new();
    fs::write(fixture.home.join("alpha/file"), "edited").unwrap();
    fs::write(fixture.home.join("alpha/other"), "edited").unwrap();
    fs::write(fixture.home.join("beta/file"), "edited").unwrap();
    fs::write(fixture.home.join("beta/other"), "left alone").unwrap();
    fixture
        .commit()
        .arg("alpha")
        .arg(fixture.home.join("beta/file"))
        .assert()
        .success();
    // The name commits all of alpha; the path commits only that file of beta.
    assert_eq!(fixture.committed("alpha/file"), b"edited");
    assert_eq!(fixture.committed("alpha/other"), b"edited");
    assert_eq!(fixture.committed("beta/file"), b"edited");
    assert_eq!(fixture.committed("beta/other"), b"original");
}

#[test]
fn a_checkout_applied_to_a_custom_target_is_committed_without_a_target_flag() {
    let fixture = Fixture::new();
    // Apply to a root other than the fixture's default, so only the recorded root can locate it.
    let custom = fixture.temp.path().join("custom-root");
    fs::create_dir_all(&custom).unwrap();
    fixture
        .command("apply")
        .args(["ov", "--no-prompt", "--target"])
        .arg(&custom)
        .assert()
        .success();
    let edited = custom.join("checkout/file");
    fs::write(&edited, "edited in custom root").unwrap();
    fixture
        .command("commit")
        .current_dir(fixture.temp.path())
        .args(["--no-prompt", "--message", "custom root"])
        .arg(&edited)
        .assert()
        .success();
    let repo = git2::Repository::open(&fixture.source).unwrap();
    assert_eq!(
        committed(&repo, "ov/file").unwrap(),
        b"edited in custom root"
    );
    // Naming the overlay works the same way, without any target flag.
    fs::write(&edited, "edited again").unwrap();
    fixture
        .command("commit")
        .current_dir(fixture.temp.path())
        .args(["ov", "--no-prompt", "--message", "again"])
        .assert()
        .success();
    assert_eq!(committed(&repo, "ov/file").unwrap(), b"edited again");
}

#[test]
fn a_path_owned_by_several_overlays_is_refused_with_its_owners_listed() {
    let temp = TempDir::new().unwrap();
    let collection = temp.path().join("collection");
    let home = temp.path().join("home");
    // Both overlays deploy to the home directory and each places a file below the same
    // `shared` directory, so the directory itself belongs to both of them.
    for name in ["alpha", "beta"] {
        let source = collection.join(name);
        fs::create_dir_all(source.join("shared")).unwrap();
        fs::write(source.join("shared").join(name), "original").unwrap();
        fs::write(source.join("over.yaml"), "mode: checkout\n").unwrap();
    }
    let repo = git2::Repository::init(&collection).unwrap();
    repo.config().unwrap().set_str("user.name", "Test").unwrap();
    repo.config()
        .unwrap()
        .set_str("user.email", "test@example.com")
        .unwrap();
    let mut index = repo.index().unwrap();
    index
        .add_all(["*"], git2::IndexAddOption::DEFAULT, None)
        .unwrap();
    index.write().unwrap();
    commit_index(&repo);
    let command = |name: &str| {
        let mut cmd = Command::cargo_bin("over").unwrap();
        cmd.env("XDG_STATE_HOME", temp.path().join("state"))
            .env("GIT_CONFIG_GLOBAL", temp.path().join("gitconfig"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .arg("--home")
            .arg(&collection)
            .arg(name)
            .current_dir(temp.path());
        cmd
    };
    for name in ["alpha", "beta"] {
        command("apply")
            .args([name, "--no-prompt", "--target"])
            .arg(&home)
            .assert()
            .success();
    }
    fs::write(home.join("shared/alpha"), "alpha edit").unwrap();
    fs::write(home.join("shared/beta"), "beta edit").unwrap();
    let head = repo.head().unwrap().target();
    command("commit")
        .args(["--no-prompt", "--message", "shared"])
        .arg(home.join("shared"))
        .assert()
        .failure()
        .stderr(
            contains("is owned by several overlays (alpha, beta)")
                .and(contains("name the overlay")),
        );
    // Nothing is committed when the operand is ambiguous.
    assert_eq!(repo.head().unwrap().target(), head);
    // Naming one owner covers the shared directory's changes for that overlay.
    command("commit")
        .args(["alpha", "--no-prompt", "--message", "shared"])
        .arg(home.join("shared"))
        .assert()
        .success();
    let tree = repo.head().unwrap().peel_to_tree().unwrap();
    let blob = |path: &str| {
        repo.find_blob(tree.get_path(Path::new(path)).unwrap().id())
            .unwrap()
            .content()
            .to_vec()
    };
    assert_eq!(blob("alpha/shared/alpha"), b"alpha edit");
}

/// Source index entries other than the committed file, which the commit brings up to date.
fn entries_beside_the_committed_file(repo: &git2::Repository) -> Vec<(Vec<u8>, git2::Oid, u16)> {
    let mut index = repo.index().unwrap();
    index.read(true).unwrap();
    index
        .iter()
        .filter(|entry| entry.path != b"ov/file")
        .map(|entry| (entry.path, entry.id, entry.flags & 0x3000))
        .collect()
}
