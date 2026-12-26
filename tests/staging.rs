//! What a virtual checkout stages stays out of the source repository's own index.

mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use assert_cmd::assert::OutputAssertExt as _;
use assert_fs::TempDir;
use pretty_assertions::assert_eq;

struct Fixture {
    temp: TempDir,
    source: PathBuf,
    target: PathBuf,
}

impl Fixture {
    fn applied() -> Self {
        let temp = TempDir::new().unwrap();
        let source = temp.path().join("source");
        let target = temp.path().join("target");
        fs::create_dir_all(source.join("ov")).unwrap();
        fs::create_dir_all(&target).unwrap();
        fs::write(source.join("ov/over.toml"), "mode = \"checkout\"\n").unwrap();
        fs::write(source.join("ov/file"), "original\n").unwrap();
        let fixture = Self {
            temp,
            source,
            target,
        };
        fixture.git(&["init", "-q", "-b", "main"]);
        fixture.git(&["add", "."]);
        fixture.git(&["commit", "-qm", "initial"]);
        common::integrate_on_commit(&fixture.source);
        fixture.over_target(&["apply", "ov"]);
        fixture
    }

    fn environment(&self, command: &mut Command) {
        command
            .env("XDG_STATE_HOME", self.temp.path().join("state"))
            .env("HOME", self.temp.path())
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_AUTHOR_NAME", "Staging")
            .env("GIT_AUTHOR_EMAIL", "staging@example.invalid")
            .env("GIT_COMMITTER_NAME", "Staging")
            .env("GIT_COMMITTER_EMAIL", "staging@example.invalid")
            .env_remove("GIT_CONFIG_GLOBAL")
            .env_remove("GIT_INDEX_FILE");
    }

    fn git(&self, args: &[&str]) -> String {
        let mut command = Command::new("git");
        command.current_dir(&self.source).args(args);
        self.environment(&mut command);
        let output = command.output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    }

    fn over(&self, args: &[&str]) {
        let mut command = common::over_command();
        self.environment(&mut command);
        command
            .current_dir(&self.target)
            .arg("--home")
            .arg(&self.source)
            .args(args)
            .assert()
            .success();
    }

    fn over_target(&self, args: &[&str]) {
        let target = self.target.to_str().unwrap();
        self.over(&[args, &["--target", target]].concat());
    }

    fn add(&self, name: &str, content: &str) {
        fs::write(self.target.join(name), content).unwrap();
        let path = self.target.join(name);
        self.over_target(&["add", "--overlay", "ov", path.to_str().unwrap()]);
    }

    fn staged(&self, path: &str) -> Option<String> {
        let repo = git2::Repository::open(&self.source).unwrap();
        let index = common::staged_index(&repo);
        let entry = index.get_path(Path::new(path), 0)?;
        let content = repo.find_blob(entry.id).unwrap().content().to_vec();
        Some(String::from_utf8(content).unwrap())
    }
}

#[test]
fn staging_a_checkout_file_leaves_the_source_repository_clean() {
    let fixture = Fixture::applied();
    fixture.add("file", "edited\n");
    fixture.add("new", "created\n");

    assert_eq!(fixture.git(&["status", "--porcelain"]), "");
    assert_eq!(fixture.staged("ov/file").as_deref(), Some("edited\n"));
    assert_eq!(fixture.staged("ov/new").as_deref(), Some("created\n"));
}

#[test]
fn staged_checkout_content_survives_garbage_collection() {
    let fixture = Fixture::applied();
    fixture.add("file", "edited\n");

    fixture.git(&["gc", "-q", "--prune=now"]);

    assert_eq!(fixture.staged("ov/file").as_deref(), Some("edited\n"));
}

#[test]
fn committing_staged_checkout_content_leaves_the_source_repository_clean() {
    let fixture = Fixture::applied();
    fixture.add("file", "edited\n");

    fixture.over(&["commit", "ov", "-m", "edit", "--no-prompt"]);

    assert_eq!(fixture.git(&["status", "--porcelain"]), "");
    assert_eq!(fixture.git(&["show", "HEAD:ov/file"]), "edited\n");
    assert_eq!(fixture.git(&["for-each-ref", "refs/worktree/over"]), "");
}

#[test]
fn a_change_staged_with_git_in_the_source_repository_survives_checkout_staging() {
    let fixture = Fixture::applied();
    fs::write(fixture.source.join("unrelated"), "by git\n").unwrap();
    fixture.git(&["add", "unrelated"]);

    fixture.add("file", "edited\n");

    assert_eq!(fixture.git(&["status", "--porcelain"]), "A  unrelated\n");
    assert_eq!(fixture.staged("unrelated").as_deref(), Some("by git\n"));
}

#[test]
fn unstaging_also_clears_an_entry_staged_in_the_source_index() {
    let fixture = Fixture::applied();
    // What a checkout staged before Over kept its own staging looks like.
    fs::write(fixture.source.join("ov/file"), "left over\n").unwrap();
    fixture.git(&["add", "ov/file"]);
    fs::write(fixture.source.join("ov/file"), "original\n").unwrap();
    let file = fixture.target.join("file");

    fixture.over_target(&["restore", "--staged", "--yes", file.to_str().unwrap()]);

    assert_eq!(fixture.git(&["status", "--porcelain"]), "");
}

#[test]
fn a_source_commit_changing_a_staged_file_is_not_reverted_by_the_stale_staging() {
    let fixture = Fixture::applied();
    fixture.add("file", "staged here\n");
    // What a pull does: the source moves on while the old staging is still recorded.
    fs::write(fixture.source.join("ov/file"), "from elsewhere\n").unwrap();
    fixture.git(&["commit", "-qam", "elsewhere"]);

    let mut commit = common::over_command();
    fixture.environment(&mut commit);
    commit
        .arg("--home")
        .arg(&fixture.source)
        .args(["commit", "ov", "-m", "stale", "--no-prompt"])
        .assert()
        .failure();

    assert_eq!(fixture.git(&["show", "HEAD:ov/file"]), "from elsewhere\n");
}

#[test]
fn a_sync_refuses_stale_staging_until_it_is_unstaged() {
    let fixture = Fixture::applied();
    fixture.add("file", "staged here\n");
    // With the target back to its old content, only the staging still disagrees.
    fs::write(fixture.target.join("file"), "original\n").unwrap();
    fs::write(fixture.source.join("ov/file"), "from elsewhere\n").unwrap();
    fixture.git(&["commit", "-qam", "elsewhere"]);

    let mut sync = common::over_command();
    fixture.environment(&mut sync);
    sync.arg("--home")
        .arg(&fixture.source)
        .args(["sync", "ov", "--no-prompt", "--target"])
        .arg(&fixture.target)
        .assert()
        .failure()
        .stderr(predicates::str::contains("changed incompatibly"));

    let file = fixture.target.join("file");
    fixture.over_target(&["restore", "--staged", "--yes", file.to_str().unwrap()]);
    fixture.over_target(&["sync", "ov", "--no-prompt"]);
    assert_eq!(fs::read_to_string(file).unwrap(), "from elsewhere\n");
}
