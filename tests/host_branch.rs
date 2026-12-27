//! `over commit` records on `host/<hostname>`; `over sync` brings that branch into `HEAD`.

mod common;

use std::fs;
use std::path::PathBuf;

use tempfile::TempDir;

struct Fixture {
    temp: TempDir,
    source: PathBuf,
    home: PathBuf,
    target: PathBuf,
}

impl Fixture {
    fn applied() -> Self {
        let temp = TempDir::new().unwrap();
        let source = temp.path().join("source");
        let home = temp.path().join("home");
        let target = home.join("target");
        fs::create_dir_all(source.join("ov")).unwrap();
        fs::create_dir_all(&home).unwrap();
        fs::write(
            source.join("ov/over.toml"),
            format!(
                "mode = 'checkout'\ntarget = {:?}\n",
                target.to_string_lossy()
            ),
        )
        .unwrap();
        fs::write(source.join("ov/file"), "original\n").unwrap();
        fs::write(source.join("ov/other"), "original\n").unwrap();
        let fixture = Self {
            temp,
            source,
            home,
            target,
        };
        fixture.git(&["init", "-q", "-b", "main"]);
        fixture.git(&["config", "core.autocrlf", "false"]);
        fixture.git(&["add", "."]);
        fixture.git(&["commit", "-qm", "initial"]);
        fixture.ok(&["apply", "ov", "--no-prompt"]);
        fixture
    }

    fn environment(&self, command: &mut std::process::Command) {
        command
            .env("XDG_STATE_HOME", self.temp.path().join("state"))
            .env("HOME", &self.home)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_AUTHOR_NAME", "Host")
            .env("GIT_AUTHOR_EMAIL", "host@example.invalid")
            .env("GIT_COMMITTER_NAME", "Host")
            .env("GIT_COMMITTER_EMAIL", "host@example.invalid")
            .env_remove("GIT_CONFIG_GLOBAL")
            .env_remove("GIT_INDEX_FILE");
    }

    fn git(&self, args: &[&str]) -> String {
        let mut command = common::git_command();
        self.environment(&mut command);
        let output = command
            .current_dir(&self.source)
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    }

    /// Runs `over` and returns whether it succeeded, with everything it printed.
    fn over(&self, args: &[&str]) -> (bool, String) {
        let mut command = common::over_command();
        self.environment(&mut command);
        let output = command
            .current_dir(&self.temp)
            .arg("--home")
            .arg(&self.source)
            .args(args)
            .output()
            .unwrap();
        let printed = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        (output.status.success(), printed)
    }

    fn ok(&self, args: &[&str]) -> String {
        let (success, printed) = self.over(args);
        assert!(success, "over {args:?}: {printed}");
        printed
    }

    fn edit_and_commit(&self, name: &str, content: &str) {
        fs::write(self.target.join(name), content).unwrap();
        self.ok(&["commit", "ov", "-m", content.trim(), "--no-prompt"]);
    }

    fn sync(&self) -> (bool, String) {
        self.over(&["sync", "ov", "--no-prompt"])
    }

    fn host(&self) -> String {
        self.git(&["for-each-ref", "--format=%(refname)", "refs/heads/host/"])
            .trim()
            .to_owned()
    }

    fn source_file(&self, name: &str) -> String {
        fs::read_to_string(self.source.join("ov").join(name)).unwrap()
    }
}

#[test]
fn a_commit_leaves_head_and_the_source_files_alone() {
    let fixture = Fixture::applied();
    let head = fixture.git(&["rev-parse", "HEAD"]);

    fixture.edit_and_commit("file", "edited\n");

    assert_eq!(fixture.git(&["rev-parse", "HEAD"]), head);
    assert_eq!(fixture.source_file("file"), "original\n");
    assert_eq!(fixture.git(&["status", "--porcelain"]), "");
    assert_eq!(
        fixture.git(&["show", &format!("{}:ov/file", fixture.host())]),
        "edited\n"
    );
}

#[test]
fn commits_made_before_a_sync_stack_on_the_host_branch() {
    let fixture = Fixture::applied();

    fixture.edit_and_commit("file", "first\n");
    fixture.edit_and_commit("file", "second\n");
    fixture.edit_and_commit("other", "third\n");

    let range = format!("HEAD..{}", fixture.host());
    assert_eq!(
        fixture.git(&["log", "--format=%s", &range]),
        "third\nsecond\nfirst\n"
    );
}

#[test]
fn sync_fast_forwards_head_and_the_source_files_to_the_host_branch() {
    let fixture = Fixture::applied();
    fixture.edit_and_commit("file", "edited\n");

    let (success, printed) = fixture.sync();

    assert!(success, "{printed}");
    assert_eq!(fixture.source_file("file"), "edited\n");
    assert_eq!(
        fixture.git(&["rev-parse", "HEAD"]),
        fixture.git(&["rev-parse", &fixture.host()])
    );
    assert_eq!(fixture.git(&["status", "--porcelain"]), "");
}

#[test]
fn sync_rebases_the_host_branch_when_head_has_moved() {
    let fixture = Fixture::applied();
    fixture.edit_and_commit("file", "from the checkout\n");
    fs::write(fixture.source.join("ov/other"), "from the source\n").unwrap();
    fixture.git(&["commit", "-qam", "elsewhere"]);

    let (success, printed) = fixture.sync();

    assert!(success, "{printed}");
    assert_eq!(
        fixture.git(&["log", "--format=%s"]),
        "from the checkout\nelsewhere\ninitial\n"
    );
    assert_eq!(fixture.source_file("file"), "from the checkout\n");
    assert_eq!(
        fs::read_to_string(fixture.target.join("other")).unwrap(),
        "from the source\n"
    );
}

#[test]
fn a_conflict_with_head_leaves_both_branches_where_they_were() {
    let fixture = Fixture::applied();
    fixture.edit_and_commit("file", "from the checkout\n");
    fs::write(fixture.source.join("ov/file"), "from the source\n").unwrap();
    fixture.git(&["commit", "-qam", "elsewhere"]);
    let head = fixture.git(&["rev-parse", "HEAD"]);
    let host = fixture.git(&["rev-parse", &fixture.host()]);

    let (success, printed) = fixture.sync();

    assert!(!success);
    assert!(
        printed.contains("conflicts with HEAD in ov/file"),
        "{printed}"
    );
    assert_eq!(fixture.git(&["rev-parse", "HEAD"]), head);
    assert_eq!(fixture.git(&["rev-parse", &fixture.host()]), host);
    assert_eq!(fixture.git(&["status", "--porcelain"]), "");
}

#[test]
fn an_edited_source_file_is_not_overwritten_by_sync() {
    let fixture = Fixture::applied();
    fixture.edit_and_commit("file", "from the checkout\n");
    fs::write(fixture.source.join("ov/file"), "being edited\n").unwrap();
    let head = fixture.git(&["rev-parse", "HEAD"]);

    let (success, printed) = fixture.sync();

    assert!(!success);
    assert!(printed.contains("could not fast-forward"), "{printed}");
    assert_eq!(fixture.git(&["rev-parse", "HEAD"]), head);
    assert_eq!(fixture.source_file("file"), "being edited\n");
}

#[test]
fn a_checkout_is_clean_after_committing_and_accepts_further_staging() {
    let fixture = Fixture::applied();
    fixture.edit_and_commit("file", "committed\n");

    let status = fixture.ok(&["status", "ov", "--verbose"]);
    assert!(status.contains("applied"), "{status}");

    fs::write(fixture.target.join("file"), "staged\n").unwrap();
    let file = fixture.target.join("file");
    fixture.ok(&["add", "--overlay", "ov", file.to_str().unwrap()]);
    fixture.ok(&["commit", "ov", "-m", "again", "--no-prompt"]);
    assert_eq!(
        fixture.git(&["show", &format!("{}:ov/file", fixture.host())]),
        "staged\n"
    );
}

#[test]
fn a_file_added_or_removed_by_an_unsynced_commit_can_be_staged_again() {
    let fixture = Fixture::applied();
    let new = fixture.target.join("new");
    fs::write(&new, "created\n").unwrap();
    fixture.ok(&["add", "--overlay", "ov", new.to_str().unwrap()]);
    fs::remove_file(fixture.target.join("other")).unwrap();
    fixture.ok(&["commit", "ov", "-m", "add and remove", "--no-prompt"]);

    fs::write(&new, "changed\n").unwrap();
    fixture.ok(&["add", "--overlay", "ov", new.to_str().unwrap()]);
    fixture.ok(&["commit", "ov", "-m", "change", "--no-prompt"]);
    let (success, printed) = fixture.sync();

    assert!(success, "{printed}");
    assert_eq!(fixture.source_file("new"), "changed\n");
    assert!(!fixture.source.join("ov/other").exists());
    assert_eq!(fixture.git(&["status", "--porcelain"]), "");
}

#[test]
fn committing_is_refused_while_the_host_branch_is_checked_out() {
    let fixture = Fixture::applied();
    fixture.edit_and_commit("file", "first\n");
    let host = fixture.host();
    fixture.git(&["switch", "-q", host.trim_start_matches("refs/heads/")]);
    fs::write(fixture.target.join("other"), "second\n").unwrap();

    let (success, printed) = fixture.over(&["commit", "ov", "-m", "second", "--no-prompt"]);

    assert!(!success);
    assert!(printed.contains("checked out"), "{printed}");
}

#[test]
fn committing_is_refused_while_another_worktree_has_the_host_branch_checked_out() {
    let fixture = Fixture::applied();
    fixture.edit_and_commit("file", "first\n");
    let worktree = fixture.temp.path().join("worktree");
    let host = fixture.host();
    fixture.git(&[
        "worktree",
        "add",
        "-q",
        worktree.to_str().unwrap(),
        host.trim_start_matches("refs/heads/"),
    ]);
    fs::write(fixture.target.join("file"), "second\n").unwrap();

    let (success, printed) = fixture.over(&["commit", "ov", "-m", "second", "--no-prompt"]);

    assert!(!success, "{printed}");
    assert!(printed.contains("checked out"), "{printed}");
}
